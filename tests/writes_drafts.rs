//! `TG_MCP_WRITES=drafts` (#193, ADR-0011): an operator makes the instance
//! drafts-only. Metadata advertises `read draft`, Consent offers two levels,
//! `write` asked for or posted is granted `draft`, and an existing write
//! Grant works as `draft` while the switch stays there, told why; with
//! writing on again, it sends again.

mod common;

use std::sync::Arc;

use common::{SequenceLogin, account, json, start_with_env};
use reqwest::StatusCode;
use rmcp::{
    RoleClient, model::CallToolRequestParams, model::ClientConfig, service::RunningService,
};
use serde_json::json;
use tg_mcp::tg::{chats::ChatId, fake::fake_issued_id};

const DRAFTS: &[(&str, &str)] = &[("TG_MCP_WRITES", "drafts")];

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

/// `tool` into Saved Messages, which every Account has.
fn into_saved_messages(tool: &'static str) -> CallToolRequestParams {
    CallToolRequestParams::new(tool).with_arguments(
        json!({ "chat_id": fake_issued_id(ChatId::User(42)), "text": "hi" })
            .as_object()
            .unwrap()
            .clone(),
    )
}

async fn tool_names(client: &Client) -> Vec<String> {
    client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[tokio::test]
async fn metadata_advertises_read_and_draft() {
    let server = start_with_env(login(), DRAFTS).await;
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
    ] {
        let (status, body) = json(server.get(path, None).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["scopes_supported"], json!(["read", "draft"]), "{path}");
    }
}

#[tokio::test]
async fn consent_offers_two_levels_and_write_gets_draft() {
    let server = start_with_env(login(), DRAFTS).await;
    let client_id = server.register().await;
    for asked in [Some("read write"), Some("draft"), Some("send"), None] {
        let (html, _) = server
            .authorize_scoped(&client_id, &common::pkce(), asked, &[("decision", "allow")])
            .await;
        assert_eq!(html.matches(r#"name="scope""#).count(), 2, "{asked:?}");
        assert!(
            html.contains(
                r#"<input type="radio" class="level" name="scope" value="read" checked>"#
            ),
            "{asked:?}: {html}"
        );
        assert!(
            html.contains(r#"<input type="radio" class="level" name="scope" value="draft">"#),
            "{asked:?}: {html}"
        );
        assert!(
            !html.contains(r#"name="scope" value="write""#),
            "{asked:?}: {html}"
        );
    }
    // A hand-made form picking Write anyway gets `draft`.
    let (_, tokens) = server
        .login_scoped(
            Some("read write"),
            &[("scope", "write"), ("decision", "allow")],
        )
        .await;
    assert_eq!(tokens["scope"], "read draft");
}

#[tokio::test]
async fn a_write_grant_works_as_draft_while_the_switch_is_there_and_sends_again_after() {
    let server = start_with_env(login(), &[]).await;
    let (_, tokens) = server
        .login_scoped(
            Some("read write"),
            &[("scope", "write"), ("decision", "allow")],
        )
        .await;
    assert_eq!(tokens["scope"], "read write");
    let token = tokens["access_token"].as_str().unwrap().to_string();

    // The operator allows Drafts only: same database, same Grant.
    let server = server.restart_with_env(login(), DRAFTS).await;
    let client = server.mcp(&token).await;
    let names = tool_names(&client).await;
    assert!(names.contains(&"save_draft".to_string()), "{names:?}");
    for gone in ["send_message", "react", "mark_read"] {
        assert!(!names.contains(&gone.to_string()), "{gone}");
    }
    let said = instructions(&client);
    assert!(
        said.contains("The operator of this server allows Drafts only"),
        "{said}"
    );
    let done = client
        .call_tool(into_saved_messages("save_draft"))
        .await
        .unwrap();
    assert_eq!(done.structured_content.unwrap()["status"], "saved");
    let refused = client
        .call_tool(into_saved_messages("send_message"))
        .await
        .expect_err("drafts only");
    assert!(
        refused
            .to_string()
            .contains("the operator of this server allows Drafts only"),
        "{refused}"
    );
    assert!(server.connector.sent().of(42).is_empty());
    client.cancel().await.unwrap();

    // On again: the Grant kept its Scopes and sends.
    let server = server.restart_with_env(login(), &[]).await;
    let client = server.mcp(&token).await;
    assert!(
        tool_names(&client)
            .await
            .contains(&"send_message".to_string())
    );
    assert!(!instructions(&client).contains("allows Drafts only"));
    client.cancel().await.unwrap();
}
