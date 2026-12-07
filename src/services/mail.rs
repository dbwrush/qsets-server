//! Outgoing email. Handlers talk to the [`Mailer`] trait so tests and local development do not
//! need an SMTP server.

use std::sync::{Arc, Mutex};

use axum::async_trait;
use lettre::{
    message::Mailbox, transport::smtp::authentication::Credentials, AsyncSmtpTransport,
    AsyncTransport, Message, Tokio1Executor,
};

// async_trait marks the boxed future `#[must_use]`, which newer clippy reports as a duplicate.
#[allow(clippy::double_must_use)]
#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String>;
}

/// Writes messages to the server log instead of sending them. Links in the log are live, so this
/// is for development only.
pub struct LogMailer;

#[async_trait]
impl Mailer for LogMailer {
    async fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        tracing::info!(
            to,
            subject,
            "email (SMTP not configured, not sent):\n{body}"
        );
        Ok(())
    }
}

/// An email held in memory by [`CaptureMailer`].
#[derive(Debug, Clone)]
pub struct SentMail {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Keeps every message so tests can read the links they contain.
#[derive(Default)]
pub struct CaptureMailer {
    sent: Mutex<Vec<SentMail>>,
}

impl CaptureMailer {
    pub fn sent(&self) -> Vec<SentMail> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl Mailer for CaptureMailer {
    async fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(SentMail {
                to: to.to_string(),
                subject: subject.to_string(),
                body: body.to_string(),
            });
        Ok(())
    }
}

pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

#[async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        let message = Message::builder()
            .from(self.from.clone())
            .to(to.parse().map_err(|e| format!("bad recipient: {e}"))?)
            .subject(subject)
            .body(body.to_string())
            .map_err(|e| format!("failed building email: {e}"))?;
        self.transport
            .send(message)
            .await
            .map(|_| ())
            .map_err(|e| format!("failed sending email: {e}"))
    }
}

/// Builds the mailer from `SMTP_*` variables; `None` when `SMTP_HOST` is unset.
///
/// `SMTP_TLS` is `starttls` (default, port 587), `tls` (implicit TLS, port 465) or `none`
/// (plaintext, for a local relay only).
pub fn smtp_mailer_from_env() -> Result<Option<SmtpMailer>, String> {
    let Ok(host) = std::env::var("SMTP_HOST") else {
        return Ok(None);
    };
    let from = std::env::var("SMTP_FROM")
        .map_err(|_| "SMTP_FROM is required when SMTP_HOST is set".to_string())?
        .parse::<Mailbox>()
        .map_err(|e| format!("SMTP_FROM is not a valid address: {e}"))?;
    let tls = std::env::var("SMTP_TLS").unwrap_or_else(|_| "starttls".to_string());
    let builder = match tls.as_str() {
        "starttls" => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host),
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(&host),
        "none" => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(
            &host,
        )),
        other => {
            return Err(format!(
                "SMTP_TLS must be starttls, tls or none, not {other}"
            ))
        }
    }
    .map_err(|e| format!("invalid SMTP_HOST: {e}"))?;
    let mut builder = builder;
    if let Ok(port) = std::env::var("SMTP_PORT") {
        let port = port
            .parse::<u16>()
            .map_err(|_| "SMTP_PORT must be a port number".to_string())?;
        builder = builder.port(port);
    }
    if let Ok(username) = std::env::var("SMTP_USERNAME") {
        let password = std::env::var("SMTP_PASSWORD").unwrap_or_default();
        builder = builder.credentials(Credentials::new(username, password));
    }
    Ok(Some(SmtpMailer {
        transport: builder.build(),
        from,
    }))
}

/// Email providers reached over an HTTPS API instead of SMTP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Provider {
    /// `domain` is the sending domain registered with Mailgun; `eu` selects the EU region.
    Mailgun {
        domain: String,
        eu: bool,
    },
    SendGrid,
    Resend,
    Postmark,
}

/// How a provider wants one message delivered, kept separate from the network call so it can be
/// tested without one.
#[derive(Debug, PartialEq)]
pub struct ApiRequest {
    pub url: String,
    pub auth: Auth,
    pub body: Payload,
}

#[derive(Debug, PartialEq)]
pub enum Auth {
    Basic { user: String, password: String },
    Bearer(String),
    Header { name: &'static str, value: String },
}

#[derive(Debug, PartialEq)]
pub enum Payload {
    Form(Vec<(String, String)>),
    Json(serde_json::Value),
}

pub struct ApiMailer {
    provider: Provider,
    api_key: String,
    from: Mailbox,
    client: reqwest::Client,
}

impl ApiMailer {
    pub fn new(provider: Provider, api_key: String, from: Mailbox) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("HTTP client");
        Self {
            provider,
            api_key,
            from,
            client,
        }
    }

    pub fn request(&self, to: &str, subject: &str, body: &str) -> ApiRequest {
        build_api_request(&self.provider, &self.api_key, &self.from, to, subject, body)
    }
}

pub fn build_api_request(
    provider: &Provider,
    api_key: &str,
    from: &Mailbox,
    to: &str,
    subject: &str,
    body: &str,
) -> ApiRequest {
    let from = from.to_string();
    match provider {
        Provider::Mailgun { domain, eu } => ApiRequest {
            url: format!(
                "https://api{}.mailgun.net/v3/{domain}/messages",
                if *eu { ".eu" } else { "" }
            ),
            auth: Auth::Basic {
                user: "api".into(),
                password: api_key.into(),
            },
            body: Payload::Form(vec![
                ("from".into(), from),
                ("to".into(), to.into()),
                ("subject".into(), subject.into()),
                ("text".into(), body.into()),
            ]),
        },
        Provider::SendGrid => ApiRequest {
            url: "https://api.sendgrid.com/v3/mail/send".into(),
            auth: Auth::Bearer(api_key.into()),
            body: Payload::Json(serde_json::json!({
                "personalizations": [{ "to": [{ "email": to }] }],
                "from": { "email": mailbox_address(&from), "name": mailbox_name(&from) },
                "subject": subject,
                "content": [{ "type": "text/plain", "value": body }],
            })),
        },
        Provider::Resend => ApiRequest {
            url: "https://api.resend.com/emails".into(),
            auth: Auth::Bearer(api_key.into()),
            body: Payload::Json(serde_json::json!({
                "from": from, "to": [to], "subject": subject, "text": body,
            })),
        },
        Provider::Postmark => ApiRequest {
            url: "https://api.postmarkapp.com/email".into(),
            auth: Auth::Header {
                name: "X-Postmark-Server-Token",
                value: api_key.into(),
            },
            body: Payload::Json(serde_json::json!({
                "From": from, "To": to, "Subject": subject, "TextBody": body,
                "MessageStream": "outbound",
            })),
        },
    }
}

// SendGrid wants the name and address of the sender separately.
fn mailbox_address(from: &str) -> String {
    from.parse::<Mailbox>()
        .map(|m| m.email.to_string())
        .unwrap_or_else(|_| from.to_string())
}

fn mailbox_name(from: &str) -> Option<String> {
    from.parse::<Mailbox>().ok().and_then(|m| m.name)
}

#[async_trait]
impl Mailer for ApiMailer {
    async fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        to.parse::<Mailbox>()
            .map_err(|e| format!("bad recipient: {e}"))?;
        let request = self.request(to, subject, body);
        let mut call = self.client.post(&request.url);
        call = match request.auth {
            Auth::Basic { user, password } => call.basic_auth(user, Some(password)),
            Auth::Bearer(token) => call.bearer_auth(token),
            Auth::Header { name, value } => call.header(name, value),
        };
        call = match request.body {
            Payload::Form(fields) => call.form(&fields),
            Payload::Json(value) => call.json(&value),
        };
        let response = call
            .send()
            .await
            .map_err(|e| format!("failed sending email: {e}"))?;
        if response.status().is_success() {
            Ok(())
        } else {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            Err(format!(
                "email provider rejected the message ({status}): {}",
                detail.chars().take(300).collect::<String>()
            ))
        }
    }
}

/// Builds the mailer from `MAIL_PROVIDER`: `mailgun`, `sendgrid`, `resend` or `postmark` send over
/// HTTPS and need `MAIL_API_KEY` and `MAIL_FROM` (Mailgun also `MAILGUN_DOMAIN`, and
/// `MAILGUN_REGION=eu` for its EU region). `smtp` or unset falls through to the `SMTP_*` settings.
pub fn api_mailer_from_env() -> Result<Option<ApiMailer>, String> {
    let name = std::env::var("MAIL_PROVIDER").unwrap_or_default();
    let provider = match name.trim().to_lowercase().as_str() {
        "" | "smtp" => return Ok(None),
        "mailgun" => Provider::Mailgun {
            domain: std::env::var("MAILGUN_DOMAIN")
                .map_err(|_| "MAILGUN_DOMAIN is required for MAIL_PROVIDER=mailgun".to_string())?,
            eu: std::env::var("MAILGUN_REGION")
                .map(|r| r.eq_ignore_ascii_case("eu"))
                .unwrap_or(false),
        },
        "sendgrid" => Provider::SendGrid,
        "resend" => Provider::Resend,
        "postmark" => Provider::Postmark,
        other => {
            return Err(format!(
                "MAIL_PROVIDER must be smtp, mailgun, sendgrid, resend or postmark, not {other}"
            ))
        }
    };
    let api_key = std::env::var("MAIL_API_KEY")
        .map_err(|_| "MAIL_API_KEY is required when MAIL_PROVIDER is set".to_string())?;
    let from = std::env::var("MAIL_FROM")
        .or_else(|_| std::env::var("SMTP_FROM"))
        .map_err(|_| "MAIL_FROM is required when MAIL_PROVIDER is set".to_string())?
        .parse::<Mailbox>()
        .map_err(|e| format!("MAIL_FROM is not a valid address: {e}"))?;
    Ok(Some(ApiMailer::new(provider, api_key, from)))
}

pub fn default_mailer() -> Arc<dyn Mailer> {
    Arc::new(LogMailer)
}

pub fn verify_email_message(link: &str) -> (&'static str, String) {
    (
        "Confirm your QSets email address",
        format!(
            "Confirm your email address for QSets by opening this link:\n\n{link}\n\n\
             The link works once and expires in 24 hours. If you did not ask for this, you can \
             ignore this message.\n"
        ),
    )
}

pub fn reset_password_message(link: &str) -> (&'static str, String) {
    (
        "Reset your QSets password",
        format!(
            "Someone asked to reset the password for the QSets account tied to this address. \
             To choose a new password, open this link:\n\n{link}\n\n\
             The link works once and expires in 1 hour. If you did not ask for this, you can \
             ignore this message; your password has not changed.\n"
        ),
    )
}

/// Sent instead of a verification link when the address already belongs to an account, so a
/// registration form cannot be used to find out which addresses are registered.
pub fn address_in_use_message(reset_url: &str) -> (&'static str, String) {
    (
        "QSets: this address already has an account",
        format!(
            "Someone tried to use this email address to create or change a QSets account, but \
             it already belongs to one. If that was you, you can sign in with this address, or \
             reset your password here:\n\n{reset_url}\n\nIf it was not you, no action is needed.\n"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from() -> Mailbox {
        "QSets <no-reply@example.com>".parse().unwrap()
    }

    #[test]
    fn mailgun_posts_a_form_to_the_domain() {
        let eu = Provider::Mailgun {
            domain: "mg.example.com".into(),
            eu: true,
        };
        let r = build_api_request(&eu, "key", &from(), "a@b.com", "Hi", "Body");
        assert_eq!(
            r.url,
            "https://api.eu.mailgun.net/v3/mg.example.com/messages"
        );
        assert_eq!(
            r.auth,
            Auth::Basic {
                user: "api".into(),
                password: "key".into()
            }
        );
        let Payload::Form(fields) = r.body else {
            panic!("form expected")
        };
        assert!(fields.contains(&("to".into(), "a@b.com".into())));
        assert!(fields.contains(&("text".into(), "Body".into())));
        let us = Provider::Mailgun {
            domain: "mg.example.com".into(),
            eu: false,
        };
        let r = build_api_request(&us, "key", &from(), "a@b.com", "Hi", "Body");
        assert_eq!(r.url, "https://api.mailgun.net/v3/mg.example.com/messages");
    }

    #[test]
    fn sendgrid_splits_the_sender() {
        let r = build_api_request(&Provider::SendGrid, "key", &from(), "a@b.com", "Hi", "Body");
        assert_eq!(r.auth, Auth::Bearer("key".into()));
        let Payload::Json(v) = r.body else {
            panic!("json expected")
        };
        assert_eq!(v["from"]["email"], "no-reply@example.com");
        assert_eq!(v["from"]["name"], "QSets");
        assert_eq!(v["personalizations"][0]["to"][0]["email"], "a@b.com");
        assert_eq!(v["content"][0]["value"], "Body");
    }

    #[test]
    fn resend_and_postmark_bodies() {
        let r = build_api_request(&Provider::Resend, "key", &from(), "a@b.com", "Hi", "Body");
        let Payload::Json(v) = r.body else {
            panic!("json expected")
        };
        assert_eq!(v["to"][0], "a@b.com");
        assert_eq!(v["text"], "Body");
        let r = build_api_request(&Provider::Postmark, "tok", &from(), "a@b.com", "Hi", "Body");
        assert_eq!(
            r.auth,
            Auth::Header {
                name: "X-Postmark-Server-Token",
                value: "tok".into()
            }
        );
        let Payload::Json(v) = r.body else {
            panic!("json expected")
        };
        assert_eq!(v["TextBody"], "Body");
        assert_eq!(v["To"], "a@b.com");
    }
}
