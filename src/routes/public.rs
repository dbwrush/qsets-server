//! The open, read-only API for other sites and tools. It only shows pools that are both in the
//! public tier and marked for the API, and ignores who is signed in, so any origin may call it.

use axum::{
    extract::{rejection::QueryRejection, Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use rand::seq::SliceRandom;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    api::{authorize_pool_access, parsed_pool},
    common::{db_error, ApiError, ApiResult},
};
use crate::{
    services::{
        authz::{Actor, PoolAccess, ANONYMOUS_TIER_RANK},
        generator::{self, BookFilter, QuestionRecord},
        security::ClientMeta,
    },
    state::{AppState, PUBLIC_API_WINDOW},
};

const DEFAULT_QUESTIONS: usize = 1;
/// Keeps one call to a handful of questions; this API is not a pool download.
const MAX_QUESTIONS: usize = 20;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/public/v1/pools", get(list_pools))
        .route("/api/public/v1/pools/:id", get(pool_detail))
        .route("/api/public/v1/pools/:id/questions", get(random_questions))
        .route_layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Rate limits each client and marks every answer, refusals included, as readable by any origin
/// and not to be cached.
async fn guard(
    State(state): State<AppState>,
    client: ClientMeta,
    request: Request,
    next: Next,
) -> Response {
    let mut response = if state.public_api_limiter.allow(&client.ip) {
        next.run(request).await
    } else {
        let mut refused = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests; wait a minute and try again",
        )
        .into_response();
        refused.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(PUBLIC_API_WINDOW.as_secs()),
        );
        refused
    };
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(sqlx::FromRow)]
struct ListedPool {
    id: i32,
    name: String,
    type_counts: Value,
    popup_message: String,
    updated_at: chrono::DateTime<chrono::Utc>,
}

async fn list_pools(State(state): State<AppState>) -> ApiResult {
    let pools = sqlx::query_as::<_, ListedPool>(
        "SELECT qp.id, qp.name, qp.type_counts, qp.popup_message, qp.updated_at
         FROM question_pools qp
         JOIN tiers t ON qp.tier_id = t.id
         WHERE t.rank = $1 AND qp.api_public
         ORDER BY qp.name, qp.id",
    )
    .bind(ANONYMOUS_TIER_RANK)
    .fetch_all(&state.pool)
    .await
    .map_err(db_error("Failed to list pools"))?;
    let pools: Vec<Value> = pools
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "type_counts": p.type_counts,
                "notice": p.popup_message,
                "updated_at": p.updated_at,
            })
        })
        .collect();
    Ok(Json(json!({ "pools": pools })).into_response())
}

/// The pool, if this API offers it. Any other pool answers exactly like a missing one, so the
/// API does not reveal which ids exist.
async fn public_pool(state: &AppState, id: i32) -> ApiResult<PoolAccess> {
    let hidden = || ApiError::not_found("Pool not found");
    let pool = authorize_pool_access(state, &Actor::anonymous(), id)
        .await
        .map_err(|error| {
            if error.status() == StatusCode::FORBIDDEN {
                hidden()
            } else {
                error
            }
        })?;
    if !pool.api_public {
        return Err(hidden());
    }
    Ok(pool)
}

async fn pool_detail(State(state): State<AppState>, Path(id): Path<i32>) -> ApiResult {
    let pool = public_pool(&state, id).await?;
    let parsed = parsed_pool(&state, &pool).await?;
    Ok(Json(json!({
        "id": pool.id,
        "name": pool.name,
        "notice": pool.popup_message,
        "updated_at": pool.updated_at,
        "books": generator::list_books(&parsed),
        "type_counts": generator::available_type_counts(&parsed),
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionQuery {
    count: Option<usize>,
    /// Comma-separated question types.
    #[serde(rename = "type")]
    types: Option<String>,
    book: Option<String>,
    /// One chapter (`3`) or a range (`1-4`) of `book`.
    chapters: Option<String>,
}

fn parse_types(value: &str) -> ApiResult<Vec<&'static str>> {
    let known = generator::available_type_counts(&[]);
    value
        .split(',')
        .map(str::trim)
        .map(|wanted| {
            known
                .keys()
                .find(|name| name.eq_ignore_ascii_case(wanted))
                .copied()
                .ok_or_else(|| ApiError::bad_request(format!("Unknown question type \"{wanted}\"")))
        })
        .collect()
}

fn parse_chapters(value: &str) -> ApiResult<(i32, i32)> {
    let (start, end) = value.split_once('-').unwrap_or((value, value));
    match (start.trim().parse(), end.trim().parse()) {
        (Ok(start), Ok(end)) if 0 < start && start <= end => Ok((start, end)),
        _ => Err(ApiError::bad_request(
            "chapters must be a chapter number or a range such as 1-4",
        )),
    }
}

async fn random_questions(
    State(state): State<AppState>,
    Path(id): Path<i32>,
    query: Result<Query<QuestionQuery>, QueryRejection>,
) -> ApiResult {
    let Query(query) = query.map_err(|error| ApiError::bad_request(error.body_text()))?;
    let count = query.count.unwrap_or(DEFAULT_QUESTIONS);
    if !(1..=MAX_QUESTIONS).contains(&count) {
        return Err(ApiError::bad_request(format!(
            "count must be between 1 and {MAX_QUESTIONS}"
        )));
    }
    let types = query.types.as_deref().map(parse_types).transpose()?;
    let chapters = query.chapters.as_deref().map(parse_chapters).transpose()?;
    if chapters.is_some() && query.book.is_none() {
        return Err(ApiError::bad_request("chapters needs a book"));
    }

    let pool = public_pool(&state, id).await?;
    let parsed = parsed_pool(&state, &pool).await?;

    let in_passage = match &query.book {
        None => parsed.as_slice().into(),
        Some(wanted) => {
            let book = generator::list_books(&parsed)
                .into_iter()
                .find(|b| b.name.eq_ignore_ascii_case(wanted.trim()))
                .ok_or_else(|| ApiError::bad_request("This pool has no such book"))?;
            let (start_chapter, end_chapter) =
                chapters.unwrap_or((book.min_chapter, book.max_chapter));
            generator::filter_by_books_cow(
                &parsed,
                &[BookFilter {
                    name: book.name,
                    start_chapter,
                    end_chapter,
                }],
            )
        }
    };
    let matching: Vec<&QuestionRecord> = in_passage
        .iter()
        .filter(|q| {
            types
                .as_ref()
                .is_none_or(|types| types.iter().any(|t| t.eq_ignore_ascii_case(&q.qtype)))
        })
        .collect();

    let mut rng = rand::thread_rng();
    let mut chosen: Vec<_> = matching.choose_multiple(&mut rng, count).collect();
    chosen.shuffle(&mut rng);
    let questions: Vec<Value> = chosen
        .into_iter()
        .map(|q| {
            json!({
                "question": q.question,
                "type": q.qtype,
                "reference": q.reference,
                "answer": q.answer,
            })
        })
        .collect();

    Ok(Json(json!({
        "pool": {"id": pool.id, "name": pool.name, "notice": pool.popup_message},
        "matching": matching.len(),
        "questions": questions,
    }))
    .into_response())
}
