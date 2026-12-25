//! `TG_MCP_WRITES=off` (#152, ADR-0011, ADR-0012): an operator makes the
//! instance read-only, Drafts and bots included. Metadata advertises `read`
//! only, Consent offers no box, a `draft`, `bots` or `write` request is granted `read`, and an
//! existing write Grant is read-only while writing stays off, told why; with
//! writing on again, it writes again.

mod common;

use std::sync::Arc;

use common::{SequenceLogin, account, json, start_with_env};
use reqwest::StatusCode;
use rmcp::{
    RoleClient, model::CallToolRequestParams, model::ClientConfig, service::RunningService,
};
use serde_json::json;
use tg_mcp::tg::{chats::ChatId, fake::fake_issued_id};

const OFF: &[(&str, &str)] = &[("TG_MCP_WRITES", "off")];

type Client = RunningService<RoleClient, ClientConfig>;

fn login() -> Arc<SequenceLogin> {
    Arc::new(SequenceLogin::new(vec![account(42, "Alice")]))
}

fn instructions(client: &Client) -> String {
    client
        .peer_info()
        .and_then(|info| info.instructions.clone())
        .unwrap()
}

/// A Draft in Saved Messages, which every Account has.
fn save_draft() -> CallToolRequestParams {
    CallToolRequestParams::new("save_draft").with_arguments(
        json!({ "chat_id": fake_issued_id(ChatId::User(42)), "text": "hi" })
            .as_object()
            .unwrap()
            .clone(),
    )
}

async fn has_write_tools(client: &Client) -> bool {
    client
        .list_all_tools()
        .await
        .unwrap()
        .iter()
        .any(|t| t.name == "save_draft" || t.name == "send_message")
}

#[tokio::test]
async fn metadata_advertises_read_only() {
    let server = start_with_env(login(), OFF).await;
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
    ] {
        let (status, body) = json(server.get(path, None).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["scopes_supported"], json!(["read"]), "{path}");
    }
}

#[tokio::test]
async fn consent_has_no_switch_and_write_asked_for_grants_read() {
    let server = start_with_env(login(), OFF).await;
    let client_id = server.register().await;
    for asked in [Some("read write"), Some("draft send"), None] {
        let (html, _) = server
            .authorize_scoped(&client_id, &common::pkce(), asked, &[("decision", "allow")])
            .await;
        assert!(!html.contains(r#"name="scope""#), "{asked:?}: {html}");
        assert!(
            html.contains(r#"<span class="read-only">read-only </span>"#),
            "{asked:?}"
        );
    }
    // A hand-made form picking a level anyway gets `read`.
    for level in ["write", "draft", "bots"] {
        let (_, tokens) = server
            .login_scoped(
                Some("read write"),
                &[("scope", level), ("decision", "allow")],
            )
            .await;
        assert_eq!(tokens["scope"], "read", "{level}");
    }
}

#[tokio::test]
async fn a_write_grant_is_read_only_while_writing_is_off_and_writes_again_after() {
    let server = start_with_env(login(), &[]).await;
    let (_, tokens) = server
        .login_scoped(
            Some("read write"),
            &[("scope", "write"), ("decision", "allow")],
        )
        .await;
    assert_eq!(tokens["scope"], "read write");
    let token = tokens["access_token"].as_str().unwrap().to_string();

    // The operator turns writing off: same database, same Grant.
    let server = server.restart_with_env(login(), OFF).await;
    let client = server.mcp(&token).await;
    assert!(!has_write_tools(&client).await);
    let said = instructions(&client);
    assert!(
        said.contains("The operator of this server turned writing off"),
        "{said}"
    );
    let refused = client
        .call_tool(save_draft())
        .await
        .expect_err("writes off");
    assert!(
        refused
            .to_string()
            .contains("the operator of this server turned writing off"),
        "{refused}"
    );
    let whoami = client
        .call_tool(CallToolRequestParams::new("whoami"))
        .await
        .unwrap();
    assert_eq!(whoami.structured_content.unwrap()["id"], 42);
    client.cancel().await.unwrap();

    // On again: the Grant kept its Scopes and writes.
    let server = server.restart_with_env(login(), &[]).await;
    let client = server.mcp(&token).await;
    assert!(has_write_tools(&client).await);
    assert!(!instructions(&client).contains("turned writing off"));
    let done = client.call_tool(save_draft()).await.unwrap();
    assert_eq!(done.structured_content.unwrap()["status"], "saved");
    client.cancel().await.unwrap();
}
