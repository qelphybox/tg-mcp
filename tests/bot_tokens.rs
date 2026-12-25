//! Bot tokens (#219): `connect_bot` → the one-time page → the token checked
//! against a fake Telegram Serverless → sealed per Grant; `list_bots`,
//! `forget_bot`; a replace refusing another bot's token; the four states of
//! Serverless; revoke erasing the tokens. Never a token in an answer.

mod common;

use common::{TestServer, account, start};
use reqwest::{StatusCode, header};
use rmcp::{
    RoleClient, model::CallToolRequestParams, model::ClientConfig, service::RunningService,
};
use serde_json::{Value, json};

type Client = RunningService<RoleClient, ClientConfig>;

const TOKEN: &str = "app500:the-secret-of-the-padel-bot";
const OTHER: &str = "app600:the-secret-of-another-bot";

async fn bots_grant(server: &TestServer) -> (String, Value, Client) {
    let (client_id, tokens) = server
        .login_scoped(Some("bots"), &[("scope", "bots"), ("decision", "allow")])
        .await;
    assert_eq!(tokens["scope"], "read bots");
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (client_id, tokens, client)
}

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

async fn link(client: &Client, bot_id: Option<i64>) -> String {
    let args = bot_id.map_or(json!({}), |id| json!({ "bot_id": id }));
    let answer = call(client, "connect_bot", args).await.unwrap();
    assert!(answer["expires_at"].is_string(), "{answer}");
    answer["url"].as_str().unwrap().to_string()
}

async fn paste(server: &TestServer, url: &str, token: &str) -> (StatusCode, String) {
    let res = server
        .http
        .post(url)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(common::form(&[("token", token)]))
        .send()
        .await
        .unwrap();
    let status = res.status();
    let body = res.text().await.unwrap();
    assert!(!body.contains("the-secret"), "the page echoes a token");
    (status, body)
}

async fn bots(client: &Client) -> Vec<Value> {
    call(client, "list_bots", json!({})).await.unwrap()["bots"]
        .as_array()
        .unwrap()
        .clone()
}

async fn rows(server: &TestServer) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM bot_tokens")
        .fetch_one(&server.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_token_pasted_on_the_page_connects_the_bot_and_the_agent_never_sees_it() {
    let server = start(vec![account(42, "Alice")]).await;
    server.serverless.add_bot(TOKEN, 500_001, "padel_bot");
    let (_, _, client) = bots_grant(&server).await;

    let url = link(&client, None).await;
    assert!(url.starts_with(&server.url("/bots/connect/")), "{url}");
    let page = server.http.get(&url).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.text().await.unwrap();
    assert!(
        html.contains("Connect a bot") && html.contains("CLI Access"),
        "{html}"
    );
    assert!(!html.contains("<script"), "the page has no JavaScript");

    // Not a token; then a token Telegram refuses: nothing stored, the link stays.
    let (status, body) = paste(&server, &url, "hello").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("looks like app123456"), "{body}");
    let (status, body) = paste(&server, &url, "app500:a-made-up-secret").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("Telegram refused this token; copy it again from CLI Access in @BotFather"),
        "{body}"
    );
    assert_eq!(rows(&server).await, 0);

    let (status, body) = paste(&server, &url, TOKEN).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Connected @padel_bot"), "{body}");
    assert_eq!(
        server.serverless.revision(TOKEN),
        Some(1),
        "nothing deployed"
    );

    // Used up: a bare 404, GET and POST.
    let used = server.http.get(&url).send().await.unwrap();
    assert_eq!(used.status(), StatusCode::NOT_FOUND);
    assert!(used.text().await.unwrap().is_empty());
    assert_eq!(paste(&server, &url, TOKEN).await.0, StatusCode::NOT_FOUND);

    let listed = bots(&client).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["bot_id"], 500_001);
    assert_eq!(listed[0]["username"], "padel_bot");
    assert!(listed[0]["connected_at"].is_string());
    assert!(!json!(listed).to_string().contains("secret"));

    // Sealed: the database holds neither the token nor its secret part.
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed_token FROM bot_tokens")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    assert!(!sealed.windows(10).any(|w| w == b"the-secret"));

    // forget_bot: gone here, the bot untouched in Telegram.
    let forgotten = call(&client, "forget_bot", json!({ "bot_id": 500_001 }))
        .await
        .unwrap();
    assert_eq!(forgotten["status"], "forgotten");
    let again = call(&client, "forget_bot", json!({ "bot_id": 500_001 }))
        .await
        .unwrap();
    assert_eq!(again["status"], "not_connected");
    assert!(bots(&client).await.is_empty());
    assert_eq!(server.serverless.revision(TOKEN), Some(1));
}

#[tokio::test]
async fn a_replace_link_refuses_another_bots_token_and_keeps_the_old_one() {
    let server = start(vec![account(42, "Alice")]).await;
    server.serverless.add_bot(TOKEN, 500_001, "padel_bot");
    server.serverless.add_bot(OTHER, 600_001, "other_bot");
    let (_, _, client) = bots_grant(&server).await;
    assert_eq!(
        paste(&server, &link(&client, None).await, TOKEN).await.0,
        StatusCode::OK
    );

    let unknown = call(&client, "connect_bot", json!({ "bot_id": 999 })).await;
    assert!(unknown.unwrap_err().contains("not connected"));

    let replace = link(&client, Some(500_001)).await;
    let html = server
        .http
        .get(&replace)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("Replace the token of @padel_bot"), "{html}");
    let (status, body) = paste(&server, &replace, OTHER).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("another bot (@other_bot)"), "{body}");
    assert!(body.contains("@padel_bot, which is kept"), "{body}");
    let listed = bots(&client).await;
    assert_eq!(listed.len(), 1);
    assert!(listed[0].get("replaced_at").is_none());

    // The old token is still the one stored: Telegram revoking the other
    // changes nothing; the same bot's new token replaces it.
    server
        .serverless
        .add_bot("app500:a-renewed-secret", 500_001, "padel_bot");
    let (status, body) = paste(&server, &replace, "app500:a-renewed-secret").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Token replaced for @padel_bot"), "{body}");
    assert!(bots(&client).await[0]["replaced_at"].is_string());
}

#[tokio::test]
async fn serverless_off_rate_limits_and_strange_answers_store_nothing() {
    let server = start(vec![account(42, "Alice")]).await;
    server.serverless.add_bot(TOKEN, 500_001, "padel_bot");
    let (_, _, client) = bots_grant(&server).await;
    let url = link(&client, None).await;

    server.serverless.refuse(TOKEN, 404, "SERVERLESS_DISABLED");
    let (status, body) = paste(&server, &url, TOKEN).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for state in [
        "Never asked",
        "On the wait-list",
        "Allowed, but off",
        "<b>On:</b>",
    ] {
        assert!(body.contains(state), "{state}: {body}");
    }
    assert!(body.contains("SERVERLESS_DISABLED"), "{body}");

    server.serverless.add_bot(TOKEN, 500_001, "padel_bot");
    server.serverless.set_retry_after(Some(30));
    let (status, body) = paste(&server, &url, TOKEN).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(body.contains("wait 30 s"), "{body}");
    server.serverless.set_retry_after(None);
    assert_eq!(
        server.serverless.calls().len(),
        2,
        "a refusal is never retried around"
    );

    server.serverless.answer_garbage(true);
    let (status, body) = paste(&server, &url, TOKEN).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(body.contains("doesn't know"), "{body}");
    server.serverless.answer_garbage(false);
    assert_eq!(rows(&server).await, 0);

    // Still usable after all that.
    assert_eq!(paste(&server, &url, TOKEN).await.0, StatusCode::OK);
}

#[tokio::test]
async fn three_open_links_and_ten_bots_at_most() {
    let server = start(vec![account(42, "Alice")]).await;
    let (_, _, client) = bots_grant(&server).await;
    for _ in 0..3 {
        link(&client, None).await;
    }
    let refused = call(&client, "connect_bot", json!({})).await.unwrap_err();
    assert!(refused.contains("3 connect links are open"), "{refused}");

    let server = start(vec![account(42, "Alice")]).await;
    let (_, _, client) = bots_grant(&server).await;
    for i in 0..10 {
        let token = format!("app{i}:secret-number-{i}");
        server
            .serverless
            .add_bot(&token, 1000 + i, &format!("bot{i}_bot"));
        let url = link(&client, None).await;
        assert_eq!(paste(&server, &url, &token).await.0, StatusCode::OK);
    }
    assert_eq!(bots(&client).await.len(), 10);
    let full = call(&client, "connect_bot", json!({})).await.unwrap_err();
    assert!(full.contains("10 bots"), "{full}");
    // A replace link is still fine.
    link(&client, Some(1003)).await;
}

#[tokio::test]
async fn revoking_the_grant_erases_its_tokens_and_ends_its_links() {
    let server = start(vec![account(42, "Alice")]).await;
    server.serverless.add_bot(TOKEN, 500_001, "padel_bot");
    let (client_id, tokens, client) = bots_grant(&server).await;
    assert_eq!(
        paste(&server, &link(&client, None).await, TOKEN).await.0,
        StatusCode::OK
    );
    let open = link(&client, None).await;
    assert_eq!(rows(&server).await, 1);

    let res = server
        .post_form(
            "/revoke",
            &[
                ("token", tokens["refresh_token"].as_str().unwrap()),
                ("client_id", &client_id),
            ],
            None,
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(rows(&server).await, 0);
    let gone = server.http.get(&open).send().await.unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_bot_tools_need_the_bots_scope() {
    let server = start(vec![account(42, "Alice")]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let names: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for tool in ["connect_bot", "list_bots", "forget_bot"] {
        assert!(!names.iter().any(|n| n == tool), "{names:?}");
    }
    let refused = call(&client, "list_bots", json!({})).await.unwrap_err();
    assert!(refused.contains("`bots`"), "{refused}");
}
