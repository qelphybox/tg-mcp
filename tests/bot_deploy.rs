//! Bots on Serverless, beta (#220): `read_bot`, `run_bot`, `deploy_bot`
//! (files, static, cron schedules) and `migrate_bot`, against a fake
//! Telegram Serverless, through the MCP server.

mod common;

use common::{TestServer, account, start};
use reqwest::header;
use rmcp::{
    RoleClient, model::CallToolRequestParams, model::ClientConfig, service::RunningService,
};
use serde_json::{Value, json};

type Client = RunningService<RoleClient, ClientConfig>;

const TOKEN: &str = "app500:the-secret-of-the-padel-bot";
const BOT: i64 = 500_001;

async fn call(client: &Client, tool: &'static str, args: Value) -> Result<Value, String> {
    let result = client
        .call_tool(
            CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
        )
        .await;
    match result {
        Ok(r) if r.is_error != Some(true) => Ok(r.structured_content.unwrap_or(Value::Null)),
        Ok(r) => Err(format!("{:?}", r.content)),
        Err(e) => Err(e.to_string()),
    }
}

/// A `bots` Grant with the padel bot connected.
async fn connected(server: &TestServer) -> Client {
    server.serverless.add_bot(TOKEN, BOT, "padel_bot");
    let (_, tokens) = server
        .login_scoped(Some("bots"), &[("scope", "bots"), ("decision", "allow")])
        .await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let link = call(&client, "connect_bot", json!({})).await.unwrap();
    let res = server
        .http
        .post(link["url"].as_str().unwrap())
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(common::form(&[("token", TOKEN)]))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    client
}

const HANDLER: &str = "import { api } from 'sdk';\n\
export default async function (message) { await api.sendMessage({ chat_id: message.chat.id, text: 'hi' }); }\n";

#[tokio::test]
async fn deploy_read_run_and_schedules() {
    let server = start(vec![account(42, "Alice")]).await;
    let client = connected(&server).await;

    let read = call(&client, "read_bot", json!({ "bot_id": BOT }))
        .await
        .unwrap();
    assert_eq!(read["revision"], 1);
    assert_eq!(read["files"], json!([]));

    // Files and a static page, then the webhook synced.
    server.serverless.unsync_webhook(TOKEN);
    let deployed = call(
        &client,
        "deploy_bot",
        json!({
            "bot_id": BOT,
            "files": [
                { "path": "handlers/message.js", "text": HANDLER },
                { "path": "tasks/tick.js", "text": "export default async () => {};" },
                { "path": "static/index.html", "text": "<p>hi</p>" },
            ],
        }),
    )
    .await
    .unwrap();
    assert_eq!(deployed["status"], "deployed", "{deployed}");
    assert_eq!(deployed["revision"], 2);
    assert_eq!(
        deployed["changed"],
        json!(["handlers/message.js", "static/index.html", "tasks/tick.js"])
    );
    assert_eq!(deployed["link"], "https://t.me/padel_bot");
    assert_eq!(deployed["webhook_in_sync"], true);
    assert!(server.serverless.webhook_in_sync(TOKEN));
    assert_eq!(
        server
            .serverless
            .module(TOKEN, "handlers/message")
            .as_deref(),
        Some(HANDLER)
    );

    // The same again: unchanged, no deploy.
    let again = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "files": [{ "path": "handlers/message.js", "text": HANDLER }] }),
    )
    .await
    .unwrap();
    assert_eq!(again["status"], "unchanged");
    assert_eq!(server.serverless.revision(TOKEN), Some(2));

    // A schedule: added, listed with its next run, removed.
    let scheduled = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "schedules": { "nightly": { "task": "tick", "cron": "0 3 * * *" } } }),
    )
    .await
    .unwrap();
    assert_eq!(scheduled["schedules_set"], json!(["nightly"]));
    let read = call(&client, "read_bot", json!({ "bot_id": BOT }))
        .await
        .unwrap();
    assert_eq!(read["revision"], 3);
    let schedules = read["schedules"].as_array().unwrap();
    assert_eq!(schedules.len(), 1, "{read}");
    assert_eq!(schedules[0]["name"], "nightly");
    assert_eq!(schedules[0]["cron"], "0 3 * * *");
    assert!(
        schedules[0]["next_run"]
            .as_str()
            .unwrap()
            .starts_with("2030-")
    );
    assert_eq!(read["webhook_in_sync"], true);
    let paths: Vec<&str> = read["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        ["handlers/message.js", "tasks/tick.js", "static/index.html"]
    );
    let removed = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "remove_schedules": ["nightly"] }),
    )
    .await
    .unwrap();
    assert_eq!(removed["schedules_removed"], json!(["nightly"]));
    assert!(server.serverless.schedule_names(TOKEN).is_empty());

    // A file's text.
    let file = call(
        &client,
        "read_bot",
        json!({ "bot_id": BOT, "path": "handlers/message.js" }),
    )
    .await
    .unwrap();
    assert_eq!(file["file"]["text"], HANDLER);
    assert!(
        call(
            &client,
            "read_bot",
            json!({ "bot_id": BOT, "path": "static/index.html" })
        )
        .await
        .unwrap_err()
        .contains("can't be read back")
    );

    // A run with an overlay deploys nothing.
    let before = server.serverless.revision(TOKEN);
    let ran = call(
        &client,
        "run_bot",
        json!({
            "bot_id": BOT,
            "module": "tasks/mark.js",
            "files": [{ "path": "tasks/mark.js", "text": "export default async () => { return \"mark-7\"; };" }],
        }),
    )
    .await
    .unwrap();
    assert_eq!(ran["value"], "mark-7", "{ran}");
    assert_eq!(ran["logs"][0]["message"], "mark-7");
    assert_eq!(ran["truncated"], false);
    assert_eq!(server.serverless.revision(TOKEN), before);
    assert!(server.serverless.module(TOKEN, "tasks/mark").is_none());
    let threw = call(
        &client,
        "run_bot",
        json!({
            "bot_id": BOT,
            "module": "tasks/mark.js",
            "files": [{ "path": "tasks/mark.js", "text": "throw new Error(\"boom\")" }],
        }),
    )
    .await
    .unwrap();
    assert_eq!(threw["error"], "RUNTIME_ERROR: Error: boom");

    // Deleting removes; a stale revision is never forced.
    let deleted = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "delete": ["static/index.html"] }),
    )
    .await
    .unwrap();
    assert_eq!(deleted["deleted"], json!(["static/index.html"]));
    assert!(server.serverless.static_paths(TOKEN).is_empty());
    server.serverless.mismatch_next_deploy();
    let err = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "files": [{ "path": "lib/x.js", "text": "export const x = 1;" }] }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("read_bot again"), "{err}");
    assert!(server.serverless.module(TOKEN, "lib/x").is_none());
}

#[tokio::test]
async fn schema_changes_are_listed_and_migrated() {
    let server = start(vec![account(42, "Alice")]).await;
    let client = connected(&server).await;
    let deployed = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "files": [{ "path": "schema.js", "text": "export default { notes: {} };" }] }),
    )
    .await
    .unwrap();
    assert_eq!(
        deployed["db_changes"],
        json!([{ "id": "create_table:notes", "kind": "create_table" }])
    );
    let migrated = call(
        &client,
        "migrate_bot",
        json!({ "bot_id": BOT, "apply": ["create_table:notes"] }),
    )
    .await
    .unwrap();
    assert_eq!(migrated["applied"], json!(["create_table:notes"]));
    assert_eq!(migrated["pending"], json!([]));
}

#[tokio::test]
async fn bad_files_and_schedules_are_refused_before_any_call() {
    let server = start(vec![account(42, "Alice")]).await;
    let client = connected(&server).await;
    let calls = server.serverless.calls().len();
    for (args, says) in [
        (
            json!({ "bot_id": BOT, "files": [{ "path": "../etc/passwd", "text": "" }] }),
            "segments",
        ),
        (
            json!({ "bot_id": BOT, "files": [{ "path": "handlers/a/b.js", "text": "" }] }),
            "no subfolders",
        ),
        (
            json!({ "bot_id": BOT, "files": [{ "path": "static/x.exe", "text": "" }] }),
            "static file",
        ),
    ] {
        let err = call(&client, "deploy_bot", args).await.unwrap_err();
        assert!(err.contains(says), "{err}");
    }
    assert_eq!(server.serverless.calls().len(), calls, "nothing was called");

    // Schedules are checked against the merged code: one GET, no deploy.
    for (schedule, says) in [
        (
            json!({ "task": "missing", "cron": "0 3 * * *" }),
            "no tasks/missing.js",
        ),
        (json!({ "task": "tick", "cron": "@daily" }), "5 fields"),
    ] {
        let err = call(
            &client,
            "deploy_bot",
            json!({ "bot_id": BOT, "schedules": { "s": schedule } }),
        )
        .await
        .unwrap_err();
        assert!(err.contains(says), "{err}");
    }
    assert!(
        !server.serverless.calls().iter().any(|c| c == "/deploy"),
        "{:?}",
        server.serverless.calls()
    );
    assert!(
        call(&client, "read_bot", json!({ "bot_id": 9 }))
            .await
            .unwrap_err()
            .contains("not connected")
    );
}

#[tokio::test]
async fn a_revoked_token_and_an_unfamiliar_answer_are_errors_never_done() {
    let server = start(vec![account(42, "Alice")]).await;
    let client = connected(&server).await;
    server.serverless.answer_garbage(true);
    let err = call(
        &client,
        "deploy_bot",
        json!({ "bot_id": BOT, "files": [{ "path": "lib/x.js", "text": "1" }] }),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("unexpected answer from Telegram Serverless (beta)"),
        "{err}"
    );
    server.serverless.answer_garbage(false);
    server.serverless.set_retry_after(Some(30));
    let err = call(&client, "read_bot", json!({ "bot_id": BOT }))
        .await
        .unwrap_err();
    assert!(err.contains("wait 30 s"), "{err}");
    server.serverless.set_retry_after(None);
    server.serverless.revoke(TOKEN);
    let err = call(&client, "read_bot", json!({ "bot_id": BOT }))
        .await
        .unwrap_err();
    assert!(err.contains("The token of @padel_bot was revoked"), "{err}");
    assert!(!err.contains("the-secret"), "{err}");
}
