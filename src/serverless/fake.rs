//! A stand-in for Telegram Serverless on 127.0.0.1, speaking the protocol of
//! [`super`]: for tests, and for the acceptance harness's Fake world. It
//! knows the bots it is told about, by token; any other token is 401.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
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
    /// Module → code.
    modules: BTreeMap<String, String>,
    /// The deployed static bundle: `{hash, manifest, config}`.
    bundle: Option<Value>,
    schedules: serde_json::Map<String, Value>,
    /// The webhook points at the deployed handlers.
    webhook_in_sync: bool,
    /// Pending database changes, after a deploy of `schema`.
    db_changes: Vec<Value>,
    /// Bundles prepared and not yet deployed: hash → `{manifest, config}`.
    prepared: HashMap<String, Value>,
}

#[derive(Default)]
struct FakeState {
    /// By the whole token.
    bots: HashMap<String, Bot>,
    /// `parameters.retry_after` for every call, while set.
    retry_after: Option<u64>,
    /// Answers that aren't the protocol, while set.
    garbage: bool,
    /// `/get` answers as a bot with nothing deployed may: `[]` for the empty
    /// sets, a `static` block without a hash, no revision (#213).
    fresh_shapes: bool,
    /// Each call's path, `/app<id>/manage` stripped (`/get`, `/run`).
    calls: Vec<String>,
    /// Static blobs Telegram holds, by sha256.
    blobs: HashMap<String, Vec<u8>>,
    /// The next deploy fails as if the bot changed in between.
    mismatch_next: bool,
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
            .route("/{app}/manage/deploy", post(deploy))
            .route("/{app}/manage/webhook", get(webhook))
            .route("/{app}/manage/webhook/sync", post(webhook_sync))
            .route("/{app}/manage/tasks", get(tasks))
            .route("/{app}/manage/migrate", post(migrate))
            .route("/{app}/manage/static/prepare", post(prepare_static))
            .route("/{app}/manage/static/blob/{hash}", put(put_blob))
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
                modules: BTreeMap::new(),
                bundle: None,
                schedules: serde_json::Map::new(),
                webhook_in_sync: true,
                db_changes: Vec::new(),
                prepared: HashMap::new(),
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

    /// `/get` answers in the shapes of a bot with nothing deployed yet.
    pub fn answer_fresh_shapes(&self, on: bool) {
        self.state().fresh_shapes = on;
    }

    /// The next deploy is refused as if the bot changed in between.
    pub fn mismatch_next_deploy(&self) {
        self.state().mismatch_next = true;
    }

    /// The deployed revision of the bot behind `token`.
    pub fn revision(&self, token: &str) -> Option<i64> {
        self.state().bots.get(token).map(|b| b.revision)
    }

    /// The paths called so far, in order (`/get`, `/run`).
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    /// The deployed code of `module` of the bot behind `token`.
    pub fn module(&self, token: &str, module: &str) -> Option<String> {
        self.state().bots.get(token)?.modules.get(module).cloned()
    }

    /// The deployed schedules' names.
    pub fn schedule_names(&self, token: &str) -> Vec<String> {
        self.state()
            .bots
            .get(token)
            .map(|b| b.schedules.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The deployed static files' paths (inside `static/`).
    pub fn static_paths(&self, token: &str) -> Vec<String> {
        self.state()
            .bots
            .get(token)
            .and_then(|b| b.bundle.as_ref()?.get("manifest")?.as_object().cloned())
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Someone else deploys to the bot behind `token`: its revision moves.
    pub fn bump_revision(&self, token: &str) {
        if let Some(bot) = self.state().bots.get_mut(token) {
            bot.revision += 1;
        }
    }

    /// The webhook of the bot behind `token` stops pointing at its handlers.
    pub fn unsync_webhook(&self, token: &str) {
        if let Some(bot) = self.state().bots.get_mut(token) {
            bot.webhook_in_sync = false;
        }
    }

    /// Whether the webhook of the bot behind `token` is in sync.
    pub fn webhook_in_sync(&self, token: &str) -> bool {
        self.state()
            .bots
            .get(token)
            .is_some_and(|b| b.webhook_in_sync)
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

/// The text of the first `"`-quoted literal after `marker`.
fn literal_after(source: &str, marker: &str) -> Option<String> {
    let rest = &source[source.find(marker)? + marker.len()..];
    Some(rest[..rest.find('"')?].to_string())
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

fn ok(result: Value) -> Response {
    Json(json!({ "ok": true, "result": result })).into_response()
}

fn token_of(headers: &HeaderMap) -> String {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_string()
}

/// Runs `change` on the authorized bot, kept in the state.
fn with_bot(
    state: &Mutex<FakeState>,
    app: &str,
    headers: &HeaderMap,
    path: &str,
    change: impl FnOnce(&mut Bot, &mut FakeState) -> Response,
) -> Response {
    if let Err(refused) = authorize(state, app, headers, path) {
        return *refused;
    }
    let token = token_of(headers);
    let mut state = state.lock().expect("fake serverless lock");
    let Some(mut bot) = state.bots.remove(&token) else {
        return error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", None);
    };
    let answer = change(&mut bot, &mut state);
    state.bots.insert(token, bot);
    answer
}

async fn get_state(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
) -> Response {
    let fresh = state.lock().expect("fake serverless lock").fresh_shapes;
    match authorize(&state, &app, &headers, "/get") {
        Ok(_) if fresh => ok(json!({
            "revision": null,
            "canonical_modules": [],
            "static": { "hash": null, "manifest": [] },
            "schedules": [],
        })),
        Ok(bot) => ok(json!({
            "revision": bot.revision,
            "canonical_modules": bot.modules,
            "static": bot.bundle,
            "schedules": bot.schedules,
        })),
        Err(refused) => *refused,
    }
}

async fn deploy(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    with_bot(&state, &app, &headers, "/deploy", |bot, state| {
        if std::mem::take(&mut state.mismatch_next)
            || body
                .get("expected_revision")
                .and_then(Value::as_i64)
                .is_some_and(|r| r != bot.revision)
        {
            return error(
                StatusCode::CONFLICT,
                "REVISION_MISMATCH",
                Some(json!({ "current_revision": bot.revision })),
            );
        }
        if let Some(manifest) = body.get("manifest").and_then(Value::as_array) {
            let changed = body.get("changed_sources").and_then(Value::as_object);
            let mut next = BTreeMap::new();
            for module in manifest.iter().filter_map(Value::as_str) {
                let code = changed
                    .and_then(|c| c.get(module))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| bot.modules.get(module).cloned());
                let Some(code) = code else {
                    return error(StatusCode::BAD_REQUEST, "MISSING_SOURCE", None);
                };
                next.insert(module.to_string(), code);
            }
            if changed.is_some_and(|c| c.contains_key("schema")) {
                bot.db_changes = vec![json!({ "kind": "create_table", "table": "notes" })];
            }
            if next.keys().any(|m| m.starts_with("handlers/")) {
                bot.webhook_in_sync = false;
            }
            bot.modules = next;
        }
        if let Some(section) = body.get("static") {
            match section.get("hash") {
                Some(Value::Bool(false)) => bot.bundle = None,
                Some(Value::String(hash)) => {
                    let Some(prepared) = bot.prepared.remove(hash) else {
                        return error(StatusCode::BAD_REQUEST, "STATIC_NOT_PREPARED", None);
                    };
                    let mut bundle = prepared;
                    bundle["hash"] = json!(hash);
                    bot.bundle = Some(bundle);
                }
                _ => return error(StatusCode::BAD_REQUEST, "INVALID_REQUEST", None),
            }
        }
        if let Some(schedules) = body.get("schedules").and_then(Value::as_object) {
            bot.schedules = schedules.clone();
        }
        bot.revision += 1;
        ok(json!({
            "revision": bot.revision,
            "canonical_modules": bot.modules,
            "db_changes": bot.db_changes,
            "static": bot.bundle,
            "schedules": bot.schedules,
        }))
    })
}

async fn webhook(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
) -> Response {
    match authorize(&state, &app, &headers, "/webhook") {
        Ok(bot) => {
            ok(json!({ "url": "https://example.invalid/hook", "in_sync": bot.webhook_in_sync }))
        }
        Err(refused) => *refused,
    }
}

async fn webhook_sync(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_bot(&state, &app, &headers, "/webhook/sync", |bot, _| {
        bot.webhook_in_sync = true;
        ok(json!({ "url": "https://example.invalid/hook", "in_sync": true }))
    })
}

async fn tasks(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
) -> Response {
    match authorize(&state, &app, &headers, "/tasks") {
        Ok(bot) => {
            let schedules: serde_json::Map<String, Value> = bot
                .schedules
                .iter()
                .map(|(name, s)| {
                    let mut s = s.clone();
                    s["next_run"] = json!(1_900_000_000);
                    (name.clone(), s)
                })
                .collect();
            ok(
                json!({ "queue": { "pending": 0, "running": 0 }, "schedules": schedules, "in_sync": true }),
            )
        }
        Err(refused) => *refused,
    }
}

async fn migrate(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    with_bot(&state, &app, &headers, "/migrate", |bot, _| {
        let apply: Vec<&str> = body
            .get("apply")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        bot.db_changes.retain(|c| {
            let id = format!(
                "{}:{}",
                c["kind"].as_str().unwrap_or_default(),
                c["table"].as_str().unwrap_or_default()
            );
            !apply.contains(&id.as_str())
        });
        ok(json!({ "db_changes": bot.db_changes }))
    })
}

async fn prepare_static(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path(app): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    with_bot(&state, &app, &headers, "/static/prepare", |bot, state| {
        let manifest = body.get("manifest").cloned().unwrap_or_else(|| json!({}));
        let missing: Vec<String> = manifest
            .as_object()
            .map(|m| {
                m.values()
                    .filter_map(|e| e.get("hash")?.as_str())
                    .filter(|h| !state.blobs.contains_key(*h))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let hash = format!("bundle{}", bot.prepared.len() + 1);
        bot.prepared.insert(
            hash.clone(),
            json!({ "manifest": manifest, "config": body.get("config").cloned().unwrap_or_else(|| json!({})) }),
        );
        ok(json!({ "hash": hash, "missing": missing, "expires_at": 0 }))
    })
}

#[derive(serde::Deserialize)]
struct BundleQuery {
    bundle: String,
}

async fn put_blob(
    State(state): State<Arc<Mutex<FakeState>>>,
    Path((app, hash)): Path<(String, String)>,
    Query(query): Query<BundleQuery>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    with_bot(&state, &app, &headers, "/static/blob", |bot, state| {
        if !bot.prepared.contains_key(&query.bundle) {
            return error(StatusCode::BAD_REQUEST, "STATIC_NOT_PREPARED", None);
        }
        if super::files::sha256_hex(&bytes) != hash {
            return error(StatusCode::BAD_REQUEST, "HASH_MISMATCH", None);
        }
        state.blobs.insert(hash, bytes.to_vec());
        ok(json!(true))
    })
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
    // The stand-in runs no JavaScript. It knows the probe's one call, the
    // Bot API's getMe; `throw new Error("…")` throws; `return "…"` returns
    // that string, logging it first.
    if let Some(message) = literal_after(source, "throw new Error(\"") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error_code": 400,
                "error_type": "RUNTIME_ERROR",
                "description": format!("Error: {message}"),
                "parameters": { "log": [{ "_": "err", "t": 0.0, "m": message }], "time": 0.01 },
            })),
        )
            .into_response();
    }
    let (result, log) = if source.contains("api.getMe()") {
        (json!({ "id": bot.id, "username": bot.username }), json!([]))
    } else if let Some(value) = literal_after(source, "return \"") {
        (json!(value), json!([{ "_": "log", "t": 0.0, "m": value }]))
    } else {
        (Value::Null, json!([]))
    };
    ok(json!({ "result": result, "log": log, "time": 0.01 }))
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

    #[tokio::test]
    async fn a_bot_with_nothing_deployed_can_be_connected() {
        let fake = FakeServerless::start().await.unwrap();
        fake.add_bot(TOKEN, 7007, "seventy_bot");
        fake.answer_fresh_shapes(true);
        let client = fake.client();
        let token = BotToken::parse(TOKEN).unwrap();

        let deployed = client.get(&token).await.unwrap();
        assert_eq!((deployed.revision, deployed.modules), (None, 0));
        let state = client.state(&token).await.unwrap();
        assert!(state.bundle.is_none());
        assert_eq!(state.schedules.map(|s| s.len()), Some(0));
        assert_eq!(client.identify(&token).await.unwrap().id, 7007);
    }

    #[tokio::test]
    async fn a_deploy_with_static_and_schedules_round_trips() {
        use crate::serverless::files::{Changes, NewSchedule, plan};
        use std::collections::BTreeMap;

        let fake = FakeServerless::start().await.unwrap();
        fake.add_bot(TOKEN, 7007, "seventy_bot");
        let client = fake.client();
        let token = BotToken::parse(TOKEN).unwrap();
        let changes = Changes {
            files: vec![
                (
                    "handlers/message.js".into(),
                    "export default async () => {};".into(),
                ),
                (
                    "tasks/tick.js".into(),
                    "export default async () => {};".into(),
                ),
                ("static/index.html".into(), "<p>hi</p>".into()),
            ],
            schedules: vec![(
                "morning".into(),
                NewSchedule {
                    task: "tick".into(),
                    cron: "0 3 * * *".into(),
                    input: None,
                    enabled: None,
                },
            )],
            ..Changes::default()
        };
        let state = client.state(&token).await.unwrap();
        let p = plan(&state, &changes).unwrap();
        let done = client.deploy(&token, &p).await.unwrap();
        assert_eq!(done.revision, 2);
        assert_eq!(done.uploaded, 1);
        assert_eq!(done.webhook, Ok(true), "synced after the deploy");
        assert_eq!(fake.static_paths(TOKEN), ["index.html"]);
        assert_eq!(fake.schedule_names(TOKEN), ["morning"]);

        let state = client.state(&token).await.unwrap();
        assert!(plan(&state, &changes).unwrap().is_unchanged());
        let runs = client.next_runs(&token).await.unwrap();
        assert_eq!(runs["morning"], Some(1_900_000_000));

        // The revision read is stale: never forced.
        fake.bump_revision(TOKEN);
        let again = Changes {
            files: vec![("lib/x.js".into(), "export const x = 1;".into())],
            ..Changes::default()
        };
        let stale = plan(&state, &again).unwrap();
        assert_eq!(
            client.deploy(&token, &stale).await,
            Err(ServerlessError::RevisionMismatch)
        );

        // A run overlays nothing deployed; a throw is an error with its logs.
        let mut sources = BTreeMap::new();
        sources.insert(
            "tasks/m".to_string(),
            "export default async () => { return \"mark-1\"; };".to_string(),
        );
        let out = client
            .run(&token, "tasks/m", &sources, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(out.value, Some(serde_json::json!("mark-1")));
        sources.insert(
            "tasks/m".to_string(),
            "throw new Error(\"boom\")".to_string(),
        );
        let out = client
            .run(&token, "tasks/m", &sources, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(out.value, None);
        assert_eq!(out.error.as_deref(), Some("RUNTIME_ERROR: Error: boom"));
        assert_eq!(out.logs[0].message, "boom");
    }
}
