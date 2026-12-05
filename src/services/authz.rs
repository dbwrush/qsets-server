use std::convert::Infallible;

use axum::{async_trait, extract::FromRequestParts, http::request::Parts};
use axum_extra::extract::cookie::CookieJar;
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{services::auth, state::AppState};

/// Rank granted to anonymous visitors; matches the seeded `public` tier.
pub const ANONYMOUS_TIER_RANK: i32 = 0;
pub const PRIVATE_TIER_RANK: i32 = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Actor {
    pub user_id: Option<i32>,
    pub tier_rank: i32,
    pub is_admin: bool,
    pub can_upload_pools: bool,
}

impl Actor {
    pub fn anonymous() -> Self {
        Self {
            user_id: None,
            tier_rank: ANONYMOUS_TIER_RANK,
            is_admin: false,
            can_upload_pools: false,
        }
    }
}

/// Resolves the caller from the session cookie; anyone without a valid session is anonymous.
#[async_trait]
impl FromRequestParts<AppState> for Actor {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        Ok(load_actor(&state.pool, &jar).await)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PoolAccess {
    pub id: i32,
    pub name: String,
    pub tier_id: i32,
    pub tier_name: String,
    pub tier_rank: i32,
    pub created_by: Option<i32>,
    pub updated_at: DateTime<Utc>,
    pub popup_message: String,
    pub print_message: String,
    pub api_public: bool,
}

/// Shared pools inherit access from lower ranks; private pools need an ownership check.
pub fn can_access_pool(actor: &Actor, pool_tier_rank: i32) -> bool {
    actor.is_admin || (pool_tier_rank != PRIVATE_TIER_RANK && pool_tier_rank <= actor.tier_rank)
}

pub fn can_read_pool(actor: &Actor, pool: &PoolAccess) -> bool {
    if pool.tier_rank == PRIVATE_TIER_RANK {
        actor.is_admin || actor.user_id.is_some_and(|id| Some(id) == pool.created_by)
    } else {
        can_access_pool(actor, pool.tier_rank)
    }
}

/// Uploaders can choose private or a shared tier at or below their own.
pub fn can_assign_pool_tier(actor: &Actor, target_tier_rank: i32) -> bool {
    if actor.is_admin {
        return true;
    }
    actor.user_id.is_some()
        && actor.can_upload_pools
        && (target_tier_rank == PRIVATE_TIER_RANK || target_tier_rank <= actor.tier_rank)
}

pub fn can_upload(actor: &Actor) -> bool {
    actor.is_admin || actor.can_upload_pools
}

pub fn can_edit_pool(actor: &Actor, created_by: Option<i32>) -> bool {
    actor.is_admin || actor.user_id.is_some_and(|id| Some(id) == created_by)
}

/// Pools may be replaced or deleted by an admin, or by the uploader who created them while they
/// still have upload permission and a tier at or above the pool's.
pub fn can_manage_pool(actor: &Actor, pool_created_by: Option<i32>, pool_tier_rank: i32) -> bool {
    if actor.is_admin {
        return true;
    }
    match (actor.user_id, pool_created_by) {
        (Some(actor_id), Some(owner_id)) => {
            actor_id == owner_id && can_assign_pool_tier(actor, pool_tier_rank)
        }
        _ => false,
    }
}

/// Checks a tier's proposed rank. `current_rank` is `None` when creating a tier.
///
/// Anonymous visitors are fixed at [`ANONYMOUS_TIER_RANK`], so the tier holding that rank is the
/// public tier: moving it would hide public pools, and ranks below it would be readable by
/// everyone while looking restricted.
pub fn validate_tier_rank(current_rank: Option<i32>, new_rank: i32) -> Result<(), &'static str> {
    if current_rank == Some(PRIVATE_TIER_RANK) {
        return Err("The private tier cannot be changed");
    }
    if new_rank < ANONYMOUS_TIER_RANK {
        return Err("Tier rank must not be negative");
    }
    if current_rank == Some(ANONYMOUS_TIER_RANK) && new_rank != ANONYMOUS_TIER_RANK {
        return Err("The public tier must keep rank 0");
    }
    Ok(())
}

pub fn can_delete_tier(tier_rank: i32) -> bool {
    tier_rank != ANONYMOUS_TIER_RANK && tier_rank != PRIVATE_TIER_RANK
}

pub async fn load_actor(pool: &PgPool, jar: &CookieJar) -> Actor {
    let Some(user_id) = auth::get_user_id_from_jar(pool, jar).await else {
        return Actor::anonymous();
    };

    let row = sqlx::query_as::<_, (bool, bool, i32)>(
        "SELECT u.is_admin, u.can_upload_pools, t.rank
         FROM users u
         JOIN tiers t ON u.tier_id = t.id
         WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await;

    match row {
        Ok(Some((is_admin, can_upload_pools, tier_rank))) => Actor {
            user_id: Some(user_id),
            tier_rank,
            is_admin,
            can_upload_pools,
        },
        _ => Actor::anonymous(),
    }
}

pub async fn load_pool_access(
    pool: &PgPool,
    pool_id: i32,
) -> Result<Option<PoolAccess>, sqlx::Error> {
    sqlx::query_as::<_, PoolAccess>(
        "SELECT qp.id, qp.name, qp.tier_id, t.name AS tier_name, t.rank AS tier_rank,
                qp.created_by, qp.updated_at, qp.popup_message, qp.print_message,
                qp.api_public
         FROM question_pools qp
         JOIN tiers t ON qp.tier_id = t.id
         WHERE qp.id = $1",
    )
    .bind(pool_id)
    .fetch_optional(pool)
    .await
}

pub async fn tier_rank(pool: &PgPool, tier_id: i32) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar::<_, i32>("SELECT rank FROM tiers WHERE id = $1")
        .bind(tier_id)
        .fetch_optional(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(tier_rank: i32, is_admin: bool, can_upload_pools: bool) -> Actor {
        Actor {
            user_id: Some(1),
            tier_rank,
            is_admin,
            can_upload_pools,
        }
    }

    #[test]
    fn anonymous_actor_has_public_rank_and_no_privileges() {
        let anon = Actor::anonymous();
        assert_eq!(anon.tier_rank, ANONYMOUS_TIER_RANK);
        assert!(!anon.is_admin);
        assert!(!anon.can_upload_pools);
        assert!(anon.user_id.is_none());
    }

    #[test]
    fn anonymous_can_read_public_tier_only() {
        let anon = Actor::anonymous();
        assert!(can_access_pool(&anon, 0));
        assert!(!can_access_pool(&anon, 1));
        assert!(!can_access_pool(&anon, 3));
    }

    #[test]
    fn user_can_read_own_tier_and_every_tier_below() {
        let regional = actor(2, false, false);
        assert!(can_access_pool(&regional, 0));
        assert!(can_access_pool(&regional, 1));
        assert!(can_access_pool(&regional, 2));
    }

    #[test]
    fn user_cannot_read_higher_tier() {
        let district = actor(1, false, false);
        assert!(!can_access_pool(&district, 2));
        assert!(!can_access_pool(&district, 99));
    }

    #[test]
    fn admin_can_read_any_tier() {
        let admin = actor(0, true, false);
        assert!(can_access_pool(&admin, 0));
        assert!(can_access_pool(&admin, 7));
    }

    #[test]
    fn upload_requires_explicit_permission() {
        assert!(!can_upload(&actor(5, false, false)));
        assert!(can_upload(&actor(0, false, true)));
        assert!(can_upload(&actor(0, true, false)));
    }

    #[test]
    fn uploader_cannot_assign_tier_above_own() {
        let uploader = actor(1, false, true);
        assert!(can_assign_pool_tier(&uploader, 0));
        assert!(can_assign_pool_tier(&uploader, 1));
        assert!(!can_assign_pool_tier(&uploader, 2));
    }

    #[test]
    fn user_without_upload_permission_cannot_assign_any_tier() {
        let reader = actor(5, false, false);
        assert!(!can_assign_pool_tier(&reader, 0));
        assert!(!can_assign_pool_tier(&reader, 5));
    }

    #[test]
    fn admin_can_assign_any_tier() {
        let admin = actor(0, true, false);
        assert!(can_assign_pool_tier(&admin, 42));
    }

    #[test]
    fn tier_count_is_not_fixed() {
        let top = actor(9, false, true);
        for rank in 0..=9 {
            assert!(can_access_pool(&top, rank));
            assert!(can_assign_pool_tier(&top, rank));
        }
        assert!(!can_access_pool(&top, 10));
    }

    #[test]
    fn uploader_may_manage_only_own_pool() {
        let uploader = actor(1, false, true);
        assert!(can_manage_pool(&uploader, Some(1), 1));
        assert!(!can_manage_pool(&uploader, Some(2), 1));
        assert!(!can_manage_pool(&uploader, None, 0));
    }

    #[test]
    fn uploader_loses_control_of_pools_above_their_current_tier_or_without_permission() {
        assert!(!can_manage_pool(&actor(1, false, true), Some(1), 2));
        assert!(!can_manage_pool(&actor(1, false, false), Some(1), 1));
    }

    #[test]
    fn admin_may_manage_any_pool() {
        let admin = actor(0, true, false);
        assert!(can_manage_pool(&admin, Some(2), 5));
        assert!(can_manage_pool(&admin, None, 0));
    }

    #[test]
    fn public_tier_rank_is_locked() {
        assert!(validate_tier_rank(Some(0), 0).is_ok());
        assert!(validate_tier_rank(Some(0), 3).is_err());
        assert!(!can_delete_tier(0));
        assert!(can_delete_tier(2));
    }

    #[test]
    fn tier_ranks_cannot_go_below_public() {
        assert!(validate_tier_rank(None, -1).is_err());
        assert!(validate_tier_rank(Some(2), -1).is_err());
        assert!(validate_tier_rank(None, 4).is_ok());
        assert!(validate_tier_rank(Some(2), 5).is_ok());
    }

    #[test]
    fn anonymous_may_not_manage_pools() {
        assert!(!can_manage_pool(&Actor::anonymous(), Some(1), 0));
    }

    #[test]
    fn original_uploaders_can_edit_without_upload_permission() {
        assert!(can_edit_pool(&actor(0, false, false), Some(1)));
        assert!(!can_edit_pool(&actor(99, false, true), Some(2)));
        assert!(!can_edit_pool(&Actor::anonymous(), None));
        assert!(!can_edit_pool(&actor(0, false, true), None));
        assert!(can_edit_pool(&actor(0, true, false), None));
    }

    #[test]
    fn private_pools_are_owner_only_regardless_of_rank() {
        let mut pool = PoolAccess {
            id: 1,
            name: "private pool".to_string(),
            tier_id: 1,
            tier_name: "private".to_string(),
            tier_rank: PRIVATE_TIER_RANK,
            created_by: Some(1),
            updated_at: Utc::now(),
            popup_message: String::new(),
            print_message: String::new(),
            api_public: false,
        };
        assert!(!can_access_pool(&Actor::anonymous(), PRIVATE_TIER_RANK));
        assert!(!can_read_pool(&Actor::anonymous(), &pool));
        assert!(can_read_pool(&actor(0, false, false), &pool));
        let mut other = actor(99, false, true);
        other.user_id = Some(2);
        assert!(!can_read_pool(&other, &pool));
        assert!(can_read_pool(&actor(0, true, false), &pool));
        assert!(can_assign_pool_tier(
            &actor(0, false, true),
            PRIVATE_TIER_RANK
        ));
        assert!(!can_assign_pool_tier(
            &actor(0, false, false),
            PRIVATE_TIER_RANK
        ));
        assert!(can_manage_pool(
            &actor(0, false, true),
            Some(1),
            PRIVATE_TIER_RANK
        ));
        assert!(!can_manage_pool(&other, Some(1), PRIVATE_TIER_RANK));
        pool.created_by = None;
        assert!(!can_read_pool(&actor(0, false, true), &pool));
        assert!(can_read_pool(&actor(0, true, false), &pool));
        assert!(validate_tier_rank(Some(PRIVATE_TIER_RANK), 0).is_err());
        assert!(!can_delete_tier(PRIVATE_TIER_RANK));
    }
}
