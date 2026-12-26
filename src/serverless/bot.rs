//! The calls that read, run, deploy and migrate a bot (#220), as
//! `@tgcloud/cli` 0.3.0 makes them. Each answer is read strictly: a field a
//! tool reports that is missing or of another type is
//! [`ServerlessError::Unexpected`], never success.

use std::collections::BTreeMap;

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::{
    Body, BotState, BotToken, MAX_DB_CHANGES, MAX_LOG_CHARS, MAX_LOG_LINES, Plan, Serverless,
    ServerlessError, StaticBundle, StaticEntry, StaticPlan, clean_text, open_envelope,
};

/// One line a run logged.
#[derive(Debug, Clone, PartialEq)]
pub struct LogLine {
    /// `log`, `dbg`, `inf`, `wrn` or `err`.
    pub level: String,
    /// Seconds since the run started.
    pub t: Option<f64>,
    pub message: String,
    /// Telegram, or this server, cut it.
    pub truncated: bool,
}

/// What a run gave: its value, or the error it ended with, and its logs.
#[derive(Debug, Clone, PartialEq)]
pub struct RunOutput {
    /// The module's return value, when it returned.
    pub value: Option<Value>,
    /// `ERROR_TYPE: description`, when it threw or Telegram refused it.
    pub error: Option<String>,
    pub logs: Vec<LogLine>,
    /// Seconds the run took.
    pub time: Option<f64>,
}

/// One database change `schema.js` asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct DbChange {
    /// `<kind>:<table>[.<column or index>]`, what migrate_bot applies.
    pub id: String,
    pub kind: String,
    /// Telegram's words about it, cut short.
    pub description: Option<String>,
}

/// What a deploy did.
#[derive(Debug, Clone, PartialEq)]
pub struct DeployOutcome {
    pub revision: i64,
    /// Pending database changes, for migrate_bot.
    pub db_changes: Vec<DbChange>,
    /// Static files uploaded (the rest Telegram already had).
    pub uploaded: usize,
    /// Whether the webhook points at the deployed handlers after the
    /// deploy; an error if that couldn't be found out or set.
    pub webhook: Result<bool, ServerlessError>,
}

impl Serverless {
    /// `GET /get`: the deployed code, static bundle and schedules.
    pub async fn state(&self, token: &BotToken) -> Result<BotState, ServerlessError> {
        let result = self.call(Method::GET, "/get", token, None).await?;
        let state =
            read_state(result).inspect_err(|err| super::note_unexpected("/get", token, err))?;
        tracing::info!(
            app_id = token.app_id(),
            revision = state.revision,
            modules = state.modules.len(),
            source_bytes = state.modules.values().map(String::len).sum::<usize>(),
            static_files = state.bundle.as_ref().map_or(0, |b| b.manifest.len()),
            schedules = state.schedules.as_ref().map_or(0, Map::len),
            "serverless state read"
        );
        Ok(state)
    }

    /// `GET /webhook`: whether the webhook points at the deployed handlers.
    pub async fn webhook_in_sync(&self, token: &BotToken) -> Result<bool, ServerlessError> {
        let result = self.call(Method::GET, "/webhook", token, None).await?;
        in_sync(&result)
    }

    /// `POST /webhook/sync`: points the webhook at the deployed handlers.
    pub async fn sync_webhook(&self, token: &BotToken) -> Result<bool, ServerlessError> {
        let result = self
            .call(Method::POST, "/webhook/sync", token, Some(json!({})))
            .await?;
        in_sync(&result)
    }

    /// `GET /tasks`: each schedule's next run (Unix seconds), by name.
    pub async fn next_runs(
        &self,
        token: &BotToken,
    ) -> Result<BTreeMap<String, Option<i64>>, ServerlessError> {
        let result = self.call(Method::GET, "/tasks", token, None).await?;
        let Value::Object(result) = result else {
            return Err(ServerlessError::Unexpected("`/tasks` that isn't an object"));
        };
        let schedules = match result.get("schedules") {
            None | Some(Value::Null) => return Ok(BTreeMap::new()),
            Some(Value::Object(s)) => s,
            Some(_) => {
                return Err(ServerlessError::Unexpected(
                    "`/tasks` with schedules that aren't an object",
                ));
            }
        };
        let mut runs = BTreeMap::new();
        for (name, schedule) in schedules {
            let next = match schedule.get("next_run") {
                None | Some(Value::Null) => None,
                Some(n) => Some(n.as_f64().filter(|n| n.is_finite()).ok_or(
                    ServerlessError::Unexpected("a next_run that isn't a number"),
                )? as i64),
            };
            runs.insert(name.clone(), next);
        }
        Ok(runs)
    }

    /// `POST /run` of `module` against `sources` (the whole module space):
    /// deploys nothing. A run that threw is an [`RunOutput::error`], with
    /// its logs; a refused token or a wait is still an error.
    pub async fn run(
        &self,
        token: &BotToken,
        module: &str,
        sources: &BTreeMap<String, String>,
        args: Value,
    ) -> Result<RunOutput, ServerlessError> {
        let body = json!({ "module": module, "sources": sources, "args": args, "ctx": {} });
        let bytes = serde_json::to_vec(&body).map_err(|_| ServerlessError::Unexpected("body"))?;
        let (status, answer) = self
            .fetch(Method::POST, "/run", "/run", token, Body::Json(bytes))
            .await?;
        let output = match open_envelope(status, &answer) {
            Ok(result) => {
                let Value::Object(result) = result else {
                    return Err(ServerlessError::Unexpected("a run that isn't an object"));
                };
                let value = result
                    .get("result")
                    .cloned()
                    .ok_or(ServerlessError::Unexpected("a run without a result"))?;
                RunOutput {
                    value: Some(value),
                    error: None,
                    logs: read_logs(result.get("log"))?,
                    time: result.get("time").and_then(Value::as_f64),
                }
            }
            Err(ServerlessError::Refused {
                error_type, detail, ..
            }) => {
                // The module threw, or Telegram wouldn't run it: its logs
                // come in `parameters`.
                let envelope: Map<String, Value> =
                    serde_json::from_slice(&answer).unwrap_or_default();
                let parameters = envelope.get("parameters");
                RunOutput {
                    value: None,
                    error: Some(match detail {
                        Some(detail) => format!("{error_type}: {detail}"),
                        None => error_type,
                    }),
                    logs: read_logs(parameters.and_then(|p| p.get("log")))?,
                    time: parameters
                        .and_then(|p| p.get("time"))
                        .and_then(Value::as_f64),
                }
            }
            Err(err) => {
                tracing::warn!(app_id = token.app_id(), path = "/run", status = status.as_u16(), error = %err, "serverless refused");
                return Err(err);
            }
        };
        tracing::info!(
            app_id = token.app_id(),
            modules = sources.len(),
            returned = output.value.is_some(),
            log_lines = output.logs.len(),
            "bot run"
        );
        Ok(output)
    }

    /// Deploys `plan`: the static bundle first (prepared, then each blob
    /// Telegram lacks), so a failed upload leaves the bot as it was; then
    /// `POST /deploy`; then the webhook, synced if it isn't.
    pub async fn deploy(
        &self,
        token: &BotToken,
        plan: &Plan,
    ) -> Result<DeployOutcome, ServerlessError> {
        let mut uploaded = 0;
        let static_section = match &plan.bundle {
            None => None,
            Some(StaticPlan::Remove) => Some(json!({ "hash": false })),
            Some(StaticPlan::Upload {
                manifest,
                config,
                blobs,
            }) => {
                let (bundle, missing) = self.prepare_static(token, manifest, config).await?;
                for hash in &missing {
                    let bytes = blobs.get(hash).ok_or(ServerlessError::Unexpected(
                        "Telegram asks for a static file this deploy doesn't have",
                    ))?;
                    let path = format!("/static/blob/{hash}?bundle={bundle}");
                    let (status, answer) = self
                        .fetch(
                            Method::PUT,
                            &path,
                            "/static/blob",
                            token,
                            Body::Bytes(bytes.clone()),
                        )
                        .await?;
                    self.opened("/static/blob", token, status, &answer)?;
                    uploaded += 1;
                }
                Some(json!({ "hash": bundle }))
            }
        };
        let mut body = Map::new();
        if let Some(manifest) = &plan.manifest {
            body.insert("manifest".into(), json!(manifest));
            body.insert("changed_sources".into(), json!(plan.changed_sources));
        }
        if let Some(section) = static_section {
            body.insert("static".into(), section);
        }
        if let Some(schedules) = &plan.schedules {
            body.insert("schedules".into(), Value::Object(schedules.clone()));
        }
        if let Some(revision) = plan.expected_revision {
            body.insert("expected_revision".into(), json!(revision));
        }
        let result = self
            .call(Method::POST, "/deploy", token, Some(Value::Object(body)))
            .await?;
        let Value::Object(result) = result else {
            return Err(ServerlessError::Unexpected("a deploy that isn't an object"));
        };
        let revision = result
            .get("revision")
            .and_then(Value::as_i64)
            .ok_or(ServerlessError::Unexpected("a deploy without a revision"))?;
        if plan.schedules.is_some() && !result.get("schedules").is_some_and(Value::is_object) {
            // The CLI reads this as "the server ignored the schedules".
            return Err(ServerlessError::Unexpected(
                "the deploy didn't report the schedules: they may not be applied",
            ));
        }
        let db_changes = read_db_changes(result.get("db_changes"))?;
        tracing::info!(
            app_id = token.app_id(),
            revision,
            changed = plan.changed_sources.len(),
            modules = plan.manifest.as_ref().map(Vec::len),
            static_uploaded = uploaded,
            schedules = plan.schedules.as_ref().map(Map::len),
            db_changes = db_changes.len(),
            "bot deployed"
        );
        let webhook = match self.webhook_in_sync(token).await {
            Ok(true) => Ok(true),
            Ok(false) => self.sync_webhook(token).await,
            Err(err) => Err(err),
        };
        Ok(DeployOutcome {
            revision,
            db_changes,
            uploaded,
            webhook,
        })
    }

    /// `POST /static/prepare`: the bundle's hash and the blobs Telegram
    /// lacks.
    async fn prepare_static(
        &self,
        token: &BotToken,
        manifest: &BTreeMap<String, StaticEntry>,
        config: &Value,
    ) -> Result<(String, Vec<String>), ServerlessError> {
        let wire: Map<String, Value> = manifest
            .iter()
            .map(|(path, e)| (path.clone(), json!({ "hash": e.hash, "size": e.size })))
            .collect();
        let result = self
            .call(
                Method::POST,
                "/static/prepare",
                token,
                Some(json!({ "manifest": wire, "config": config })),
            )
            .await?;
        let bundle = result
            .get("hash")
            .and_then(Value::as_str)
            .filter(|h| is_token_word(h))
            .ok_or(ServerlessError::Unexpected(
                "a static bundle without a hash",
            ))?
            .to_string();
        let missing = match result.get("missing") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(list)) => list
                .iter()
                .map(|h| {
                    h.as_str()
                        .filter(|h| is_sha256(h))
                        .map(str::to_string)
                        .ok_or(ServerlessError::Unexpected(
                            "a missing blob that isn't a hash",
                        ))
                })
                .collect::<Result<_, _>>()?,
            Some(_) => {
                return Err(ServerlessError::Unexpected(
                    "a static bundle whose missing isn't a list",
                ));
            }
        };
        Ok((bundle, missing))
    }

    /// `POST /migrate` applying the changes `apply` (ids from a deploy's
    /// `db_changes`): the changes still pending after it.
    pub async fn migrate(
        &self,
        token: &BotToken,
        apply: &[String],
    ) -> Result<Vec<DbChange>, ServerlessError> {
        let result = self
            .call(
                Method::POST,
                "/migrate",
                token,
                Some(json!({ "apply": apply })),
            )
            .await?;
        let pending = match &result {
            Value::Object(r) => read_db_changes(r.get("db_changes"))?,
            Value::Bool(true) | Value::Null => Vec::new(),
            _ => {
                return Err(ServerlessError::Unexpected(
                    "a migration that isn't an object",
                ));
            }
        };
        tracing::info!(
            app_id = token.app_id(),
            applied = apply.len(),
            pending = pending.len(),
            "bot migrated"
        );
        Ok(pending)
    }
}

/// `in_sync` of a webhook answer.
fn in_sync(result: &Value) -> Result<bool, ServerlessError> {
    result
        .get("in_sync")
        .and_then(Value::as_bool)
        .ok_or(ServerlessError::Unexpected(
            "a webhook answer without in_sync",
        ))
}

/// `GET /get`'s result.
pub(super) fn read_state(result: Value) -> Result<BotState, ServerlessError> {
    let Value::Object(result) = result else {
        return Err(ServerlessError::Unexpected("`/get` that isn't an object"));
    };
    // A bot with nothing deployed yet may have no revision (the CLI
    // deploys without `expected_revision` then); one that is there must be
    // a number.
    let revision = match result.get("revision") {
        None | Some(Value::Null) => None,
        Some(revision) => Some(revision.as_i64().ok_or(ServerlessError::Unexpected(
            "`/get` with a revision that isn't a number",
        ))?),
    };
    let mut modules = BTreeMap::new();
    // An empty set may come as `[]` on a bot with nothing deployed yet (a
    // guess, #213): the CLI reads it as no modules (`canonical_modules || {}`).
    match result.get("canonical_modules") {
        None | Some(Value::Null) => {}
        Some(Value::Array(empty)) if empty.is_empty() => {}
        Some(Value::Object(sources)) => {
            for (module, code) in sources {
                let code = code
                    .as_str()
                    .ok_or(ServerlessError::Unexpected("a module that isn't text"))?;
                modules.insert(module.clone(), code.to_string());
            }
        }
        Some(_) => {
            return Err(ServerlessError::Unexpected(
                "`/get` with canonical_modules that aren't an object",
            ));
        }
    }
    // No static bundle: absent, null, false, `[]`, or a block without a hash
    // (the CLI keeps a block only if it has one: `parsed.hash ? parsed : null`).
    let bundle = match result.get("static") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::Array(empty)) if empty.is_empty() => None,
        Some(Value::Object(block)) if !has_hash(block) => None,
        Some(Value::Object(block)) => Some(read_bundle(block)?),
        Some(_) => return Err(ServerlessError::Unexpected("`/get` with an odd static")),
    };
    // A bot without schedules may answer `[]`: an empty set, not an odd one.
    let schedules = match result.get("schedules") {
        None | Some(Value::Null) => None,
        Some(Value::Array(empty)) if empty.is_empty() => Some(Map::new()),
        Some(Value::Object(s)) => {
            if s.values().any(|e| !e.is_object()) {
                return Err(ServerlessError::Unexpected(
                    "a schedule that isn't an object",
                ));
            }
            Some(s.clone())
        }
        Some(_) => return Err(ServerlessError::Unexpected("`/get` with odd schedules")),
    };
    Ok(BotState {
        revision,
        modules,
        bundle,
        schedules,
    })
}

/// Whether a `static` block names a bundle: a hash that is a non-empty string.
fn has_hash(block: &Map<String, Value>) -> bool {
    block
        .get("hash")
        .and_then(Value::as_str)
        .is_some_and(|hash| !hash.is_empty())
}

fn read_bundle(block: &Map<String, Value>) -> Result<StaticBundle, ServerlessError> {
    let hash = block
        .get("hash")
        .and_then(Value::as_str)
        .ok_or(ServerlessError::Unexpected(
            "a static bundle without a hash",
        ))?
        .to_string();
    let mut manifest = BTreeMap::new();
    match block.get("manifest") {
        None | Some(Value::Null) => {}
        Some(Value::Object(files)) => {
            for (path, entry) in files {
                let hash = entry
                    .get("hash")
                    .and_then(Value::as_str)
                    .filter(|h| is_sha256(h))
                    .ok_or(ServerlessError::Unexpected(
                        "a static file without a sha256",
                    ))?;
                let size = entry
                    .get("size")
                    .and_then(Value::as_u64)
                    .ok_or(ServerlessError::Unexpected("a static file without a size"))?;
                manifest.insert(
                    path.clone(),
                    StaticEntry {
                        hash: hash.to_ascii_lowercase(),
                        size,
                    },
                );
            }
        }
        Some(_) => {
            return Err(ServerlessError::Unexpected(
                "a static manifest that isn't an object",
            ));
        }
    }
    Ok(StaticBundle {
        hash,
        manifest,
        config: block.get("config").cloned().unwrap_or_else(|| json!({})),
    })
}

fn read_logs(log: Option<&Value>) -> Result<Vec<LogLine>, ServerlessError> {
    let entries = match log {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(ServerlessError::Unexpected("a run log that isn't a list")),
    };
    Ok(entries
        .iter()
        .take(MAX_LOG_LINES)
        .map(|entry| {
            let (message, cut) = match (entry.get("m"), entry.get("M")) {
                (_, Some(m)) => (m, true),
                (Some(m), None) => (m, false),
                (None, None) => (&Value::Null, false),
            };
            let text = match message {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            let message = clean_text(&text, MAX_LOG_CHARS);
            LogLine {
                level: entry
                    .get("_")
                    .and_then(Value::as_str)
                    .filter(|l| l.len() <= 8 && l.bytes().all(|b| b.is_ascii_lowercase()))
                    .unwrap_or("log")
                    .to_string(),
                t: entry.get("t").and_then(Value::as_f64),
                truncated: cut || message.len() < text.len(),
                message,
            }
        })
        .collect())
}

fn read_db_changes(changes: Option<&Value>) -> Result<Vec<DbChange>, ServerlessError> {
    let list = match changes {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(ServerlessError::Unexpected("db_changes that aren't a list")),
    };
    list.iter()
        .take(MAX_DB_CHANGES)
        .map(|change| {
            let word = |key: &str| {
                change
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|w| is_token_word(w))
            };
            let kind = word("kind").ok_or(ServerlessError::Unexpected(
                "a database change without a kind",
            ))?;
            let table = word("table").ok_or(ServerlessError::Unexpected(
                "a database change without a table",
            ))?;
            // As `@tgcloud/cli`'s changeId(): the server computes the same.
            let id = match (word("column"), word("index")) {
                (Some(column), _) => format!("{kind}:{table}.{column}"),
                (None, Some(index)) => format!("{kind}:{table}.{index}"),
                (None, None) => format!("{kind}:{table}"),
            };
            let description = ["description", "reason", "action"]
                .iter()
                .filter_map(|k| change.get(*k).and_then(Value::as_str))
                .map(|t| clean_text(t, 300))
                .collect::<Vec<_>>();
            Ok(DbChange {
                id,
                kind: kind.to_string(),
                description: (!description.is_empty()).then(|| description.join(" ")),
            })
        })
        .collect()
}

/// A word safe in a URL or an id: letters, digits, `_`, `-`, at most 128.
fn is_token_word(w: &str) -> bool {
    (1..=128).contains(&w.len())
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_sha256(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The detail of an error envelope, for the stand-in's tests.
#[cfg(test)]
fn detail_of(body: &str) -> Option<String> {
    let envelope: Map<String, Value> = serde_json::from_str(body).ok()?;
    super::refusal_detail(&envelope)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_is_read_strictly() {
        let state = read_state(json!({
            "revision": 3,
            "canonical_modules": { "handlers/message": "x" },
            "static": { "hash": "b", "manifest": { "index.html": { "hash": "a".repeat(64), "size": 2 } }, "config": {"spa": true} },
            "schedules": { "m": { "task": "t", "cron": "0 6 * * *" } },
        }))
        .unwrap();
        assert_eq!(state.revision, Some(3));
        assert_eq!(state.bundle.unwrap().manifest["index.html"].size, 2);
        assert_eq!(state.schedules.unwrap().len(), 1);
        for odd in [
            json!([]),
            json!({"revision": "3"}),
            json!({"canonical_modules": {"a": 1}}),
            json!({"canonical_modules": ["handlers/message"]}),
            json!({"static": {"hash": "b", "manifest": {"x": {"hash": "zz", "size": 1}}}}),
            json!({"static": ["index.html"]}),
            json!({"schedules": {"m": 1}}),
            json!({"schedules": [{"task": "t"}]}),
        ] {
            assert!(
                matches!(read_state(odd.clone()), Err(ServerlessError::Unexpected(_))),
                "{odd}"
            );
        }
    }

    #[test]
    fn a_bot_with_nothing_deployed_reads_as_empty() {
        // The shapes an empty bot may give (#213): `[]` for empty sets, a
        // static block without a hash, no revision.
        for fresh in [
            json!({}),
            json!({"revision": null, "canonical_modules": [], "static": [], "schedules": []}),
            json!({"revision": 0, "canonical_modules": {}, "static": {}, "schedules": {}}),
            json!({"canonical_modules": null, "static": {"hash": null, "manifest": {}}}),
            json!({"static": {"hash": "", "manifest": []}}),
            json!({"static": {"hash": false}}),
        ] {
            let state = read_state(fresh.clone()).unwrap_or_else(|e| panic!("{fresh}: {e}"));
            assert!(state.modules.is_empty(), "{fresh}");
            assert!(state.bundle.is_none(), "{fresh}");
            assert!(
                state.schedules.as_ref().is_none_or(Map::is_empty),
                "{fresh}"
            );
        }
        let state = read_state(json!({"schedules": []})).unwrap();
        assert_eq!(
            state.schedules,
            Some(Map::new()),
            "`[]` is the empty set, known"
        );
    }

    #[test]
    fn db_change_ids_are_the_clis() {
        let changes = read_db_changes(Some(&json!([
            { "kind": "create_table", "table": "users" },
            { "kind": "create_column", "table": "users", "column": "name", "reason": "new" },
            { "kind": "create_index", "table": "users", "index": "by_name" },
        ])))
        .unwrap();
        let ids: Vec<_> = changes.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "create_table:users",
                "create_column:users.name",
                "create_index:users.by_name"
            ]
        );
        assert!(read_db_changes(Some(&json!([{ "table": "x" }]))).is_err());
    }

    #[test]
    fn logs_are_cut_and_cleaned() {
        let logs = read_logs(Some(&json!([
            { "_": "inf", "t": 0.1, "m": "hi\u{1b}[31m" },
            { "_": "err", "M": "long…" },
            { "m": {"a": 1} },
        ])))
        .unwrap();
        assert_eq!(logs[0].message, "hi[31m");
        assert!(logs[1].truncated);
        assert_eq!(logs[2].level, "log");
        assert_eq!(logs[2].message, r#"{"a":1}"#);
        assert_eq!(
            detail_of(r#"{"ok":false,"description":"boom"}"#).as_deref(),
            Some("boom")
        );
    }
}
