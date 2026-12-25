//! A stand-in for Telegram Serverless on 127.0.0.1, speaking the protocol of
//! [`super`]: for tests, and for the acceptance harness's Fake world. It
//! knows the bots it is told about, by token; any other token is 401.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use super::Serverless;

/// One bot the stand-in hosts.
#[derive(Debug, Clone)]
struct Bot {
    id: i64,
    username: String,
    revision: i64,
    /// Answer every call with this well-formed refusal instead.
    refusal: Option<(u16, &'static str)>,
}

#[derive(Default)]
struct FakeState {
    /// By the whole token.
    bots: HashMap<String, Bot>,
    /// `parameters.retry_after` for every call, while set.
    retry_after: Option<u64>,
    /// Answers that aren't the protocol, while set.
    garbage: bool,
    /// Each call's path, `/app<id>/manage` stripped (`/get`, `/run`).
    calls: Vec<String>,
}

/// The running stand-in. Dropping it stops it.
pub struct FakeServerless {
    base: String,
    state: Arc<Mutex<FakeState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeServerless {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeServerless {
    /// Serves on a free port of 127.0.0.1.
    pub async fn start() -> std::io::Result<Self> {
        let state = Arc::new(Mutex::new(FakeState::default()));
        let app = Router::new()
            .route("/{app}/manage/get", get(get_state))
            .route("/{app}/manage/run", post(run))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { base, state, task })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// A client of this stand-in.
    pub fn client(&self) -> Serverless {
        Serverless::local(&self.base).expect("a loopback URL")
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().expect("fake serverless lock")
    }

    /// Hosts bot `id` (`@username`) under `token` (`app<n>:<secret>`).
    pub fn add_bot(&self, token: &str, id: i64, username: &str) {
        self.state().bots.insert(
            token.to_string(),
            Bot {
                id,
                username: username.into(),
                revision: 1,
                refusal: None,
            },
        );
    }

    /// Telegram stops accepting `token` (revoked in @BotFather).
    pub fn revoke(&self, token: &str) {
        self.state().bots.remove(token);
    }

    /// Every call with `token` gets this refusal (`error_type`, HTTP status),
    /// as for a bot Serverless isn't on for.
    pub fn refuse(&self, token: &str, status: u16, error_type: &'static str) {
        if let Some(bot) = self.state().bots.get_mut(token) {
            bot.refusal = Some((status, error_type));
        }
    }

    /// Every call is asked to wait `seconds` (`None`: no more).
    pub fn set_retry_after(&self, seconds: Option<u64>) {
        self.state().retry_after = seconds;
    }

    /// Every answer is something that isn't the protocol.
    pub fn answer_garbage(&self, on: bool) {
        self.state().garbage = on;
    }

    /// The deployed revision of the bot behind `token`.
    pub fn revision(&self, token: &str) -> Option<i64> {
        self.state().bots.get(token).map(|b| b.revision)
    }

    /// The paths called so far, in order (`/get`, `/run`).
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }
}

/// The bot a call is for, or the answer refusing it.
fn authorize(
    state: &Mutex<FakeState>,
    app: &str,
    headers: &HeaderMap,
    path: &str,
) -> Result<Bot, Box<Response>> {
    let mut state = state.lock().expect("fake serverless lock");
    state.calls.push(path.into());
    if state.garbage {
        return Err(Box::new(
            (StatusCode::OK, "<html>maintenance</html>").into_response(),
        ));
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    let bot = token
        .split_once(':')
        .filter(|(a, _)| *a == app)
        .and_then(|_| state.bots.get(token).cloned());
    let Some(bot) = bot else {
        return Err(Box::new(error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            None,
        )));
    };
    if let Some(seconds) = state.retry_after {
        return Err(Box::new(error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            Some(json!({ "retry_after": seconds })),
        )));
    }
    if let Some((status, error_type)) = bot.refusal {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        return Err(Box::new(error(status, error_type, None)));
    }
    Ok(bot)
}

fn error(status: StatusCode, error_type: &str, parameters: Option<Value>) -> Response {
    let mut body = json!({
        "ok": false,
        "error_code": status.as_u16(),
        "error_type": error_type,
        "description": "refused by the fake",
    });
    if let Some(p) = parameters {
        body["parameters"] = p;
    }
    (status, Json(body)).into_response()
}

async fn get_state(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
) -> Response {
    match authorize(&state, &app, &headers, "/get") {
        Ok(bot) => Json(json!({
            "ok": true,
            "result": { "revision": bot.revision, "canonical_modules": {} },
        }))
        .into_response(),
        Err(refused) => *refused,
    }
}

async fn run(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let bot = match authorize(&state, &app, &headers, "/run") {
        Ok(bot) => bot,
        Err(refused) => return *refused,
    };
    let module = body
        .get("module")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(source) = body
        .get("sources")
        .and_then(|s| s.get(module))
        .and_then(Value::as_str)
    else {
        return error(StatusCode::BAD_REQUEST, "MODULE_NOT_FOUND", None);
    };
    // Only the probe's one call is simulated: the Bot API's getMe.
    let result = if source.contains("api.getMe()") {
        json!({ "id": bot.id, "username": bot.username })
    } else {
        Value::Null
    };
    Json(json!({
        "ok": true,
        "result": { "result": result, "log": [], "time": 0.01 },
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serverless::{BotIdentity, BotToken, ServerlessError};

    const TOKEN: &str = "app77:fake-secret-of-bot-seventy-seven";

    #[tokio::test]
    async fn get_and_the_probe_run_against_the_stand_in() {
        let fake = FakeServerless::start().await.unwrap();
        fake.add_bot(TOKEN, 7007, "seventy_bot");
        let client = fake.client();
        let token = BotToken::parse(TOKEN).unwrap();

        let deployed = client.get(&token).await.unwrap();
        assert_eq!((deployed.revision, deployed.modules), (Some(1), 0));
        assert_eq!(
            client.identify(&token).await.unwrap(),
            BotIdentity {
                id: 7007,
                username: Some("seventy_bot".into())
            }
        );
        assert_eq!(fake.revision(TOKEN), Some(1), "the probe deployed nothing");
        assert_eq!(fake.calls(), ["/get", "/run"]);

        let other = BotToken::parse("app77:another-secret").unwrap();
        assert_eq!(client.get(&other).await, Err(ServerlessError::TokenRefused));
        fake.set_retry_after(Some(12));
        assert_eq!(
            client.get(&token).await,
            Err(ServerlessError::RetryAfter { seconds: 12 })
        );
        fake.set_retry_after(None);
        fake.answer_garbage(true);
        assert!(matches!(
            client.identify(&token).await,
            Err(ServerlessError::Unexpected(_))
        ));
    }
}
