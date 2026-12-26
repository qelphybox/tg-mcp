//! The Telegram Serverless client (#213, #219), beta: the only code that
//! knows the protocol of `@tgcloud/cli` 0.3.0, which Telegram doesn't
//! document. Every call goes to `https://cloud.telegram.org/app<id>/manage…`
//! with `Authorization: Bearer app<id>:<secret>` (a [`BotToken`]); no caller
//! gives a URL.
//!
//! Answers are an envelope, `{ok: true, result}` or `{ok: false,
//! description, error_code, error_type, parameters}`. Anything else, or an
//! envelope without the field a call needs, is [`ServerlessError::Unexpected`]:
//! never success. 401/403 is [`ServerlessError::TokenRefused`];
//! `parameters.retry_after` is [`ServerlessError::RetryAfter`], reported and
//! never retried around (like `FLOOD_WAIT`).
//!
//! Logs carry the app id, sizes and the revision: never a token, its secret
//! part, code or a run's value.

mod bot;
pub mod fake;
pub mod files;
mod token;

use std::{sync::Arc, time::Duration};

use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};

pub use self::bot::{DbChange, DeployOutcome, LogLine, RunOutput};
use self::files::{BotState, Plan, StaticBundle, StaticEntry, StaticPlan};
pub use self::token::{BotToken, MAX_TOKEN_BYTES, TokenFormatError};

/// Where Telegram Serverless answers.
pub const TELEGRAM: &str = "https://cloud.telegram.org";
/// How long one call may take, connecting included.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// The largest answer read; a longer one is an error.
pub const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
/// Longest `error_type` passed on, in characters.
const MAX_ERROR_TYPE_CHARS: usize = 64;
/// Longest bot username Telegram gives (32), with room.
const MAX_USERNAME_CHARS: usize = 64;
/// Longest refusal text passed on to the agent, in characters.
const MAX_DETAIL_CHARS: usize = 1000;
/// Longest log message kept, in characters.
const MAX_LOG_CHARS: usize = 2000;
/// Most log lines kept of one run.
const MAX_LOG_LINES: usize = 200;
/// Most database changes reported.
pub const MAX_DB_CHANGES: usize = 100;

/// The module the probe run executes: it asks the Bot API which bot this is.
/// A task, because `/run` runs only `handlers/`, `endpoints/` and `tasks/`.
pub const PROBE_MODULE: &str = "tasks/tgmcp_whoami";
/// Its source. `/run` deploys nothing: the bot's code stays as it is.
pub const PROBE_SOURCE: &str = "import { api } from 'sdk';\n\
export default async () => { const me = await api.getMe(); return { id: me.id, username: me.username }; };\n";

/// Which bot a token is, as the probe run found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotIdentity {
    /// The bot's Telegram user id.
    pub id: i64,
    /// Its username, without `@`.
    pub username: Option<String>,
}

/// What `GET /get` says of the deployed code, in sizes only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deployed {
    /// `None` while nothing is deployed.
    pub revision: Option<i64>,
    pub modules: usize,
    pub source_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerlessError {
    /// 401 or 403: Telegram doesn't accept this token (wrong, revoked, or
    /// Serverless off for its bot).
    #[error("Telegram refused this token")]
    TokenRefused,
    /// Telegram asks to wait (`parameters.retry_after`). Never retried around.
    #[error("Telegram Serverless asks to wait {seconds} s before more requests")]
    RetryAfter { seconds: u64 },
    /// A well-formed error envelope: Telegram said no, for a reason of its own.
    /// `detail` is Telegram's `description` with the `parameters` that
    /// locate it (module, path, line…), cut short and without control
    /// characters: for the agent, which treats it as data. Never logged.
    #[error("Telegram Serverless refused the request ({error_type}, HTTP {status})")]
    Refused {
        status: u16,
        error_type: String,
        detail: Option<String>,
    },
    /// A deploy's `expected_revision` is no longer the bot's revision: it
    /// changed since it was read. Never forced.
    #[error("the bot changed since you read it; read_bot again")]
    RevisionMismatch,
    /// Not the protocol this client knows.
    #[error(
        "unexpected answer from Telegram Serverless (beta): nothing was changed or nothing is \
         reported as done ({0})"
    )]
    Unexpected(&'static str),
    /// Telegram Serverless couldn't be reached, or took too long.
    #[error("Telegram Serverless can't be reached right now")]
    Unreachable,
}

/// The HTTPS client to Telegram Serverless.
#[derive(Clone)]
pub struct Serverless {
    http: reqwest::Client,
    base: Arc<str>,
}

impl std::fmt::Debug for Serverless {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Serverless")
            .field("base", &self.base)
            .finish()
    }
}

/// Logs which shape of an answer this client didn't know: the reason is this
/// file's own text, never anything Telegram sent.
pub(crate) fn note_unexpected(path: &'static str, token: &BotToken, err: &ServerlessError) {
    if let ServerlessError::Unexpected(reason) = err {
        tracing::warn!(
            app_id = token.app_id(),
            path,
            reason,
            "serverless answer not understood"
        );
    }
}

impl Serverless {
    /// The client of `https://cloud.telegram.org`, the only host it calls.
    pub fn telegram() -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("ring supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
        let http = builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .build()
            .expect("the Serverless client builds");
        Self {
            http,
            base: TELEGRAM.into(),
        }
    }

    /// A client of a stand-in on this machine (`http://127.0.0.1:<port>`):
    /// [`fake::FakeServerless`] in tests and the acceptance harness's Fake
    /// world. Anything but a loopback address is refused.
    pub fn local(base: &str) -> Option<Self> {
        let url = url::Url::parse(base).ok()?;
        let loopback = match url.host()? {
            url::Host::Ipv4(ip) => ip.is_loopback(),
            url::Host::Ipv6(ip) => ip.is_loopback(),
            url::Host::Domain(_) => false,
        };
        if url.scheme() != "http" || !loopback || url.path() != "/" {
            return None;
        }
        let http = builder().build().ok()?;
        Some(Self {
            http,
            base: base.trim_end_matches('/').into(),
        })
    }

    /// `GET /get`: checks the token, and says what is deployed, in sizes.
    pub async fn get(&self, token: &BotToken) -> Result<Deployed, ServerlessError> {
        let state = self.state(token).await?;
        Ok(Deployed {
            revision: state.revision,
            modules: state.modules.len(),
            source_bytes: state.modules.values().map(String::len).sum(),
        })
    }

    /// The probe run: `POST /run` of [`PROBE_SOURCE`], which deploys nothing
    /// and returns the bot's id and username from `api.getMe()`.
    pub async fn identify(&self, token: &BotToken) -> Result<BotIdentity, ServerlessError> {
        let body = json!({
            "module": PROBE_MODULE,
            "sources": { PROBE_MODULE: PROBE_SOURCE },
            "args": {},
            "ctx": {},
        });
        let result = self.call(Method::POST, "/run", token, Some(body)).await?;
        self.read_identity(&result)
            .inspect_err(|err| note_unexpected("/run (probe)", token, err))
            .inspect(|identity| {
                tracing::info!(
                    app_id = token.app_id(),
                    bot_id = identity.id,
                    "bot identified"
                );
            })
    }

    fn read_identity(&self, result: &Value) -> Result<BotIdentity, ServerlessError> {
        let value = result
            .get("result")
            .ok_or(ServerlessError::Unexpected("a run without a result"))?;
        let id = value
            .get("id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or(ServerlessError::Unexpected("the probe run gave no bot id"))?;
        let username = match value.get("username") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) if is_username(name) => Some(name.clone()),
            Some(_) => {
                return Err(ServerlessError::Unexpected(
                    "the probe run gave a bad username",
                ));
            }
        };
        Ok(BotIdentity { id, username })
    }

    /// One call: `method` on `/app<id>/manage<path>`, its envelope opened.
    async fn call(
        &self,
        method: Method,
        path: &'static str,
        token: &BotToken,
        body: Option<Value>,
    ) -> Result<Value, ServerlessError> {
        let body = match body {
            Some(body) => Body::Json(
                serde_json::to_vec(&body).map_err(|_| ServerlessError::Unexpected("body"))?,
            ),
            None => Body::None,
        };
        let (status, bytes) = self.fetch(method, path, path, token, body).await?;
        self.opened(path, token, status, &bytes)
    }

    fn opened(
        &self,
        path: &'static str,
        token: &BotToken,
        status: StatusCode,
        bytes: &[u8],
    ) -> Result<Value, ServerlessError> {
        let opened = open_envelope(status, bytes);
        match &opened {
            Ok(_) => tracing::debug!(
                app_id = token.app_id(),
                path,
                bytes = bytes.len(),
                "serverless answered"
            ),
            Err(err) => tracing::warn!(
                app_id = token.app_id(),
                path,
                status = status.as_u16(),
                bytes = bytes.len(),
                error = %err,
                "serverless refused"
            ),
        }
        opened
    }

    /// One request, its answer read up to [`MAX_RESPONSE_BYTES`]. `path`
    /// follows `/app<id>/manage`; `log_path` is what logs name.
    async fn fetch(
        &self,
        method: Method,
        path: &str,
        log_path: &'static str,
        token: &BotToken,
        body: Body,
    ) -> Result<(StatusCode, Vec<u8>), ServerlessError> {
        let url = format!("{}/{}/manage{path}", self.base, token.app_id());
        let mut request = self
            .http
            .request(method, url)
            .header(header::AUTHORIZATION, token.bearer()?)
            .header(header::ACCEPT, "application/json");
        request = match body {
            Body::None => request,
            Body::Json(bytes) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(bytes),
            Body::Bytes(bytes) => request
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CONTENT_LENGTH, bytes.len())
                .body(bytes),
        };
        let mut response = request.send().await.map_err(|err| {
            // reqwest's errors name the URL, never a header.
            tracing::warn!(app_id = token.app_id(), path = log_path, error = %err, "serverless unreachable");
            ServerlessError::Unreachable
        })?;
        let status = response.status();
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                        return Err(ServerlessError::Unexpected("an answer over 5 MiB"));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => return Err(ServerlessError::Unreachable),
            }
        }
        Ok((status, bytes))
    }
}

/// A request's body.
enum Body {
    None,
    Json(Vec<u8>),
    Bytes(Vec<u8>),
}

/// Make ring rustls's process-wide crypto provider, unless one is already:
/// reqwest is built without one (no aws-lc in the image), and a client
/// made without a TLS config of its own, as rmcp's in tests, needs it. Called
/// before any client is built; idempotent.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// The client every call shares: a timeout, no redirects, no proxy from the
/// environment, no cookies.
fn builder() -> reqwest::ClientBuilder {
    install_crypto_provider();
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .user_agent(concat!("tg-mcp/", env!("CARGO_PKG_VERSION")))
}

/// The `result` of a success envelope, or the error the answer is.
pub fn open_envelope(status: StatusCode, body: &[u8]) -> Result<Value, ServerlessError> {
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(ServerlessError::TokenRefused);
    }
    let Ok(Value::Object(mut envelope)) = serde_json::from_slice::<Value>(body) else {
        return Err(ServerlessError::Unexpected("not a JSON envelope"));
    };
    match envelope.get("ok") {
        Some(Value::Bool(true)) => {
            if !status.is_success() {
                return Err(ServerlessError::Unexpected("ok with an error status"));
            }
            envelope
                .remove("result")
                .ok_or(ServerlessError::Unexpected("ok without a result"))
        }
        Some(Value::Bool(false)) => {
            let code = envelope.get("error_code").and_then(Value::as_u64);
            if matches!(code, Some(401 | 403)) {
                return Err(ServerlessError::TokenRefused);
            }
            if let Some(seconds) = envelope
                .get("parameters")
                .and_then(|p| p.get("retry_after"))
                .and_then(Value::as_u64)
            {
                return Err(ServerlessError::RetryAfter {
                    seconds: seconds.max(1),
                });
            }
            let error_type = envelope
                .get("error_type")
                .and_then(Value::as_str)
                .filter(|t| is_error_type(t))
                .unwrap_or("UNKNOWN")
                .to_string();
            if status.is_success() {
                // An error carried by a 2xx: not a shape this client knows.
                return Err(ServerlessError::Unexpected(
                    "an error with a success status",
                ));
            }
            let parameters = envelope.get("parameters");
            if error_type == "REVISION_MISMATCH"
                || status == StatusCode::CONFLICT
                || parameters
                    .and_then(|p| p.get("current_revision"))
                    .is_some_and(Value::is_number)
            {
                return Err(ServerlessError::RevisionMismatch);
            }
            Err(ServerlessError::Refused {
                status: status.as_u16(),
                error_type,
                detail: refusal_detail(&envelope),
            })
        }
        _ => Err(ServerlessError::Unexpected("an envelope without `ok`")),
    }
}

/// Telegram's `description` and the `parameters` that locate it, as
/// `@tgcloud/cli` prints them: control characters dropped, cut short.
fn refusal_detail(envelope: &serde_json::Map<String, Value>) -> Option<String> {
    let mut detail = envelope
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if let Some(Value::Object(p)) = envelope.get("parameters") {
        let mut located = Vec::new();
        for key in [
            "module", "path", "paths", "field", "rule", "index", "pattern", "name", "from", "to",
            "file", "line", "reason", "limit", "max",
        ] {
            let shown = match p.get(key) {
                Some(Value::String(v)) => v.clone(),
                Some(Value::Number(v)) => v.to_string(),
                Some(Value::Array(v)) => v
                    .iter()
                    .filter_map(|x| {
                        x.as_str()
                            .map(str::to_string)
                            .or_else(|| x.as_i64().map(|n| n.to_string()))
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => continue,
            };
            if !detail.contains(&shown) {
                located.push(format!("{key}: {shown}"));
            }
        }
        if !located.is_empty() {
            detail = format!("{detail} ({})", located.join(", "));
        }
    }
    let clean = clean_text(&detail, MAX_DETAIL_CHARS);
    (!clean.trim().is_empty()).then_some(clean)
}

/// `text` without control characters (newlines and tabs kept), at most
/// `max` characters, `…` where cut.
pub fn clean_text(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .take(max + 1)
        .collect();
    if out.chars().count() > max {
        out = out.chars().take(max).collect();
        out.push('…');
    }
    out
}

/// `SOME_ERROR`: upper-case letters, digits and `_`, short. Anything else
/// from Telegram is not passed on.
fn is_error_type(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_ERROR_TYPE_CHARS
        && t.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// A Telegram username: letters, digits and `_`.
pub fn is_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_USERNAME_CHARS
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(status: u16, body: &str) -> Result<Value, ServerlessError> {
        open_envelope(StatusCode::from_u16(status).unwrap(), body.as_bytes())
    }

    #[test]
    fn a_success_envelope_gives_its_result() {
        assert_eq!(
            open(200, r#"{"ok":true,"result":{"a":1}}"#),
            Ok(json!({"a": 1}))
        );
    }

    #[test]
    fn unfamiliar_shapes_are_errors_never_success() {
        for (status, body) in [
            (200, "not json"),
            (200, "[]"),
            (200, r#"{"result":1}"#),
            (200, r#"{"ok":"yes","result":1}"#),
            (200, r#"{"ok":true}"#),
            (500, r#"{"ok":true,"result":1}"#),
            (200, r#"{"ok":false,"error_type":"X"}"#),
        ] {
            assert!(
                matches!(open(status, body), Err(ServerlessError::Unexpected(_))),
                "{status} {body}"
            );
        }
    }

    #[test]
    fn refusals_retry_after_and_errors_are_told_apart() {
        assert_eq!(open(401, "whatever"), Err(ServerlessError::TokenRefused));
        assert_eq!(open(403, ""), Err(ServerlessError::TokenRefused));
        assert_eq!(
            open(400, r#"{"ok":false,"error_code":401,"description":"x"}"#),
            Err(ServerlessError::TokenRefused)
        );
        assert_eq!(
            open(
                429,
                r#"{"ok":false,"error_type":"RATE_LIMITED","parameters":{"retry_after":7}}"#
            ),
            Err(ServerlessError::RetryAfter { seconds: 7 })
        );
        assert_eq!(
            open(
                404,
                r#"{"ok":false,"error_type":"APP_NOT_FOUND","description":"<b>"}"#
            ),
            Err(ServerlessError::Refused {
                status: 404,
                error_type: "APP_NOT_FOUND".into(),
                detail: Some("<b>".into()),
            })
        );
        // Only a well-formed type is a type; the description is detail,
        // with what locates it and without control characters.
        assert_eq!(
            open(
                400,
                r#"{"ok":false,"error_type":"<script>","description":"Syntax\u001b error","parameters":{"module":"handlers/message","line":3}}"#
            ),
            Err(ServerlessError::Refused {
                status: 400,
                error_type: "UNKNOWN".into(),
                detail: Some("Syntax error (module: handlers/message, line: 3)".into()),
            })
        );
        for mismatch in [
            r#"{"ok":false,"error_type":"REVISION_MISMATCH"}"#,
            r#"{"ok":false,"error_type":"X","parameters":{"current_revision":5}}"#,
        ] {
            assert_eq!(open(400, mismatch), Err(ServerlessError::RevisionMismatch));
        }
        assert_eq!(
            open(409, r#"{"ok":false,"error_type":"CONFLICT"}"#),
            Err(ServerlessError::RevisionMismatch)
        );
    }

    #[test]
    fn only_loopback_http_is_a_local_stand_in() {
        assert!(Serverless::local("http://127.0.0.1:8080").is_some());
        assert!(Serverless::local("http://[::1]:8080/").is_some());
        for bad in [
            "https://127.0.0.1:8080",
            "http://example.com",
            "http://10.0.0.1",
            "http://127.0.0.1:1/x",
            "nonsense",
        ] {
            assert!(Serverless::local(bad).is_none(), "{bad}");
        }
    }
}
