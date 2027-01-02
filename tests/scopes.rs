//! Scopes (ADR-0012): flags, `read` always, `draft` and `bots` independent,
//! `write` implying both. Asked for at `/authorize`, chosen on Consent with
//! checkboxes, only Read ticked when the page opens, carried by the Grant
//! through its Tokens.
//! Grants stored with `draft` before 0.5.0 are `draft` again; those stored
//! with `send` or `organize` and no `draft` are read-only and told to connect again.

mod common;

use common::{REDIRECT, account, form, json, location, pkce, query, start};
use reqwest::StatusCode;
use rmcp::{RoleClient, model::ClientConfig, service::RunningService};
use serde_json::{Value, json};

const ALLOW: (&str, &str) = ("decision", "allow");
const WRITE: (&str, &str) = ("scope", "write");
const DRAFT: (&str, &str) = ("scope", "draft");
const READ: (&str, &str) = ("scope", "read");
const BOTS: (&str, &str) = ("scope", "bots");

type Client = RunningService<RoleClient, ClientConfig>;

const WRITE_TOOLS: [&str; 11] = [
    "delete_messages",
    "edit_message",
    "mark_read",
    "pin_message",
    "react",
    "save_draft",
    "send_media",
    "send_message",
    "send_poll",
    "upload_file",
    "vote",
];

async fn refresh(
    server: &common::TestServer,
    client_id: &str,
    tokens: &Value,
    scope: &str,
) -> Value {
    let (status, body) = json(
        server
            .post_form(
                "/token",
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
                    ("client_id", client_id),
                    ("scope", scope),
                ],
                None,
            )
            .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn instructions(client: &Client) -> String {
    client
        .peer_info()
        .and_then(|info| info.instructions.clone())
        .unwrap()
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
async fn the_token_response_says_what_consent_granted() {
    let server = start(vec![account(42, "Alice")]).await;
    for (asked, consent, granted) in [
        // Claude Code and others that ask for nothing, or for read.
        (None, &[ALLOW][..], "read"),
        (Some("read"), &[ALLOW], "read"),
        // Writing asked for, and the user leaves Read only or picks a level.
        (Some("read write"), &[READ, ALLOW], "read"),
        (Some("read write"), &[ALLOW], "read"),
        (Some("read write"), &[DRAFT, ALLOW], "read draft"),
        (Some("read write"), &[WRITE, ALLOW], "read write"),
        (Some("read draft"), &[DRAFT, ALLOW], "read draft"),
        // The flags: Drafts and Bots alone or together; Write brings both.
        (Some("read draft bots write"), &[BOTS, ALLOW], "read bots"),
        (
            Some("read draft bots write"),
            &[DRAFT, BOTS, ALLOW],
            "read draft bots",
        ),
        (
            Some("read draft bots write"),
            &[DRAFT, BOTS, WRITE, ALLOW],
            "read write",
        ),
        (Some("bots"), &[WRITE, ALLOW], "read write"),
        (None, &[BOTS, ALLOW], "read bots"),
        // Picked by the user though the app didn't ask.
        (None, &[WRITE, ALLOW], "read write"),
        (None, &[DRAFT, ALLOW], "read draft"),
        // Old names from cached metadata still log in.
        (Some("read draft send organize"), &[ALLOW], "read"),
        (Some("send"), &[WRITE, ALLOW], "read write"),
        // A hand-made or old form gets no more than it names.
        (
            Some("send"),
            &[
                ("scope", "send"),
                ("scope", "organize"),
                ("chat", "chat:8"),
                ALLOW,
            ],
            "read",
        ),
    ] {
        let (_, tokens) = server.login_scoped(asked, consent).await;
        assert_eq!(
            tokens["scope"], granted,
            "asked {asked:?}, posted {consent:?}"
        );
    }
}

#[tokio::test]
async fn consent_opens_with_only_read_ticked_whatever_was_asked() {
    let server = start(vec![account(42, "Alice")]).await;
    let client_id = server.register().await;
    for asked in [
        None,
        Some("read"),
        Some("draft"),
        Some("bots"),
        Some("write"),
        Some("read draft bots write"),
        Some("send organize"),
        Some("read draft send organize"),
    ] {
        let (html, _) = server
            .authorize_scoped(&client_id, &pkce(), asked, &[ALLOW])
            .await;
        assert_eq!(
            html.matches(r#"name="scope""#).count(),
            3,
            "{asked:?}: {html}"
        );
        for checkbox in [
            r#"<input type="checkbox" class="flag" checked disabled>"#,
            r#"<input type="checkbox" class="flag" name="scope" value="draft">"#,
            r#"<input type="checkbox" class="flag" name="scope" value="bots">"#,
            r#"<input type="checkbox" class="flag" name="scope" value="write">"#,
        ] {
            assert!(html.contains(checkbox), "{asked:?} {checkbox}: {html}");
        }
        assert_eq!(html.matches(" checked").count(), 1, "{asked:?}: {html}");
        assert!(
            html.contains(r#"<span class="read-only">read-only </span>"#),
            "{asked:?}: {html}"
        );
        for gone in [r#"value="send""#, "consent/chats", r#"type="radio""#] {
            assert!(!html.contains(gone), "{asked:?} {gone}: {html}");
        }
    }
    // Nothing on Consent opens a Telegram connection: the Live clients are
    // only those of Grants, and none exists yet.
    assert_eq!(server.connector.live_clients(), 0);
}

#[tokio::test]
async fn unknown_scopes_are_invalid_scope() {
    let server = start(vec![account(42, "Alice")]).await;
    let client_id = server.register().await;
    for scope in [
        "teleport",
        "read teleport",
        "READ",
        "Write",
        "Bots",
        "read,write",
        &"read ".repeat(60),
    ] {
        let path = format!(
            "{}&{}",
            server.authorize_path(&client_id, &pkce(), "s1"),
            form(&[("scope", scope)])
        );
        let res = server.get(&path, None).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "{scope}");
        let to = location(&res);
        assert!(to.as_str().starts_with(REDIRECT), "{to}");
        assert_eq!(
            query(&to, "error").as_deref(),
            Some("invalid_scope"),
            "{scope}"
        );
        assert_eq!(query(&to, "state").as_deref(), Some("s1"));
    }
}

/// Scopes live on the Grant: a refresh keeps them, whatever `scope` it asks for.
/// Other Scopes mean a new Grant.
#[tokio::test]
async fn refresh_keeps_the_grants_scopes_and_never_upgrades() {
    let server = start(vec![account(42, "Alice")]).await;

    let (client_id, tokens) = server.login_scoped(Some("write"), &[WRITE, ALLOW]).await;
    let narrower = refresh(&server, &client_id, &tokens, "read").await;
    assert_eq!(narrower["scope"], "read write");

    let (client_id, tokens) = server.login_scoped(None, &[ALLOW]).await;
    let wider = refresh(&server, &client_id, &tokens, "read write").await;
    assert_eq!(wider["scope"], "read");
    let again = refresh(&server, &client_id, &wider, "draft send").await;
    assert_eq!(again["scope"], "read");

    let (client_id, tokens) = server.login_scoped(Some("draft"), &[DRAFT, ALLOW]).await;
    let wider = refresh(&server, &client_id, &tokens, "read write").await;
    assert_eq!(wider["scope"], "read draft");

    let (client_id, tokens) = server.login_scoped(Some("bots"), &[BOTS, ALLOW]).await;
    let wider = refresh(&server, &client_id, &tokens, "read draft bots write").await;
    assert_eq!(wider["scope"], "read bots");
}

#[tokio::test]
async fn both_metadata_documents_advertise_read_draft_bots_and_write() {
    let server = start(vec![account(42, "Alice")]).await;
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
    ] {
        let (status, body) = json(server.get(path, None).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["scopes_supported"],
            json!(["read", "draft", "bots", "write"]),
            "{path}"
        );
    }
}

/// A write Grant sees the four write tools more and is told it may write in
/// any of the user's chats; reading and prompts are the same for both.
#[tokio::test]
async fn mcp_tells_each_grant_its_own_scopes() {
    let server = start(vec![account(42, "Alice")]).await;
    let (_, reader) = server.login_scoped(None, &[ALLOW]).await;
    let (_, writer) = server.login_scoped(Some("write"), &[WRITE, ALLOW]).await;
    assert_eq!(writer["scope"], "read write");

    let reader = server.mcp(reader["access_token"].as_str().unwrap()).await;
    let writer = server.mcp(writer["access_token"].as_str().unwrap()).await;
    let read_only = instructions(&reader);
    assert!(
        read_only.contains("Read-only access to the connected Telegram account"),
        "{read_only}"
    );
    let writes = instructions(&writer);
    assert!(!writes.contains("Read-only"), "{writes}");
    assert!(writes.contains("in any of the user's chats"), "{writes}");
    assert!(
        writes.contains("Each write may or may not be approved by the user's app"),
        "{writes}"
    );

    let read_tools = tool_names(&reader).await;
    assert!(read_tools.contains(&"whoami".to_string()));
    assert!(read_tools.contains(&"get_drafts".to_string()));
    let mut write_tools = tool_names(&writer).await;
    for name in WRITE_TOOLS {
        assert!(!read_tools.contains(&name.to_string()), "{name}");
        assert!(write_tools.contains(&name.to_string()), "{name}");
    }
    for name in BOT_TOOLS {
        assert!(!read_tools.contains(&name.to_string()), "{name}");
        assert!(write_tools.contains(&name.to_string()), "{name}");
    }
    write_tools.retain(|name| {
        !WRITE_TOOLS.contains(&name.as_str()) && !BOT_TOOLS.contains(&name.as_str())
    });
    assert_eq!(
        write_tools, read_tools,
        "the write and bot tools are the only additions"
    );

    // Prompts read nothing and name only `read` tools: every Grant gets them.
    let prompts = |list: Vec<rmcp::model::Prompt>| {
        list.into_iter()
            .map(|p| p.name.to_string())
            .collect::<Vec<_>>()
    };
    let read_prompts = prompts(reader.list_all_prompts().await.unwrap());
    assert!(!read_prompts.is_empty());
    assert_eq!(
        prompts(writer.list_all_prompts().await.unwrap()),
        read_prompts
    );

    // Every write tool refused to the reader, naming the Scope it needs.
    for name in WRITE_TOOLS {
        let refused = reader
            .call_tool(rmcp::model::CallToolRequestParams::new(name))
            .await
            .expect_err(name);
        let scope = if name == "save_draft" {
            "draft"
        } else {
            "write"
        };
        assert!(
            refused
                .to_string()
                .contains(&format!("needs the `{scope}` Scope")),
            "{name}: {refused}"
        );
    }
    reader.cancel().await.unwrap();
    writer.cancel().await.unwrap();
}

/// The tools of `bots` (#219).
const BOT_TOOLS: [&str; 7] = [
    "connect_bot",
    "deploy_bot",
    "forget_bot",
    "list_bots",
    "migrate_bot",
    "read_bot",
    "run_bot",
];

/// A `bots` Grant lists what a reader lists and the bot tools, is told it
/// is read-only in its chats, and a write is refused, naming the flag it lacks.
#[tokio::test]
async fn a_bots_grant_lists_the_read_tools_and_the_bot_tools() {
    let server = start(vec![account(42, "Alice")]).await;
    let (_, reader) = server.login_scoped(None, &[ALLOW]).await;
    let (_, bots) = server.login_scoped(Some("bots"), &[BOTS, ALLOW]).await;
    let (_, both) = server.login_scoped(None, &[DRAFT, BOTS, ALLOW]).await;
    assert_eq!(bots["scope"], "read bots");
    assert_eq!(both["scope"], "read draft bots");
    let reader = server.mcp(reader["access_token"].as_str().unwrap()).await;
    let bots = server.mcp(bots["access_token"].as_str().unwrap()).await;
    let both = server.mcp(both["access_token"].as_str().unwrap()).await;
    let mut listed = tool_names(&bots).await;
    for name in BOT_TOOLS {
        assert!(listed.contains(&name.to_string()), "{name}");
    }
    listed.retain(|name| !BOT_TOOLS.contains(&name.as_str()));
    assert_eq!(listed, tool_names(&reader).await);
    let mut names = tool_names(&both).await;
    assert!(names.contains(&"save_draft".to_string()));
    names.retain(|name| name != "save_draft" && !BOT_TOOLS.contains(&name.as_str()));
    assert_eq!(names, tool_names(&reader).await);
    assert!(instructions(&bots).contains("Read-only access"));

    for (client, scope, has) in [
        (&bots, "draft", "read bots"),
        (&both, "write", "read draft bots"),
    ] {
        let name = if scope == "draft" {
            "save_draft"
        } else {
            "send_message"
        };
        let refused = client
            .call_tool(rmcp::model::CallToolRequestParams::new(name))
            .await
            .expect_err(name);
        assert!(
            refused.to_string().contains(&format!(
                "{name} needs the `{scope}` Scope, which this connection was not granted (it \
                 has: {has})"
            )),
            "{name}: {refused}"
        );
    }
    assert!(server.connector.sent().of(42).is_empty());
    for client in [reader, bots, both] {
        client.cancel().await.unwrap();
    }
}

/// A draft Grant sees the read tools and `save_draft`, nothing else; it
/// writes a Draft, and a send is refused as drafts-only and sends nothing.
#[tokio::test]
async fn a_draft_grant_writes_drafts_and_never_sends() {
    let server = start(vec![account(42, "Alice")]).await;
    let (_, reader) = server.login_scoped(None, &[ALLOW]).await;
    let (_, drafter) = server.login_scoped(Some("write"), &[DRAFT, ALLOW]).await;
    assert_eq!(drafter["scope"], "read draft");
    let reader = server.mcp(reader["access_token"].as_str().unwrap()).await;
    let drafter = server.mcp(drafter["access_token"].as_str().unwrap()).await;

    let said = instructions(&drafter);
    assert!(said.contains("Drafts-only access"), "{said}");
    let mut names = tool_names(&drafter).await;
    assert!(names.contains(&"save_draft".to_string()));
    names.retain(|name| name != "save_draft");
    assert_eq!(
        names,
        tool_names(&reader).await,
        "save_draft is the only addition"
    );

    let saved_messages = tg_mcp::tg::fake::fake_issued_id(tg_mcp::tg::chats::ChatId::User(42));
    let args = json!({ "chat_id": saved_messages, "text": "hi" });
    let done = drafter
        .call_tool(
            rmcp::model::CallToolRequestParams::new("save_draft")
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(done.structured_content.unwrap()["status"], "saved");
    for name in ["send_message", "react", "mark_read"] {
        let refused = drafter
            .call_tool(
                rmcp::model::CallToolRequestParams::new(name)
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .expect_err(name);
        assert!(
            refused
                .to_string()
                .contains("This connection is drafts-only"),
            "{name}: {refused}"
        );
    }
    assert!(server.connector.sent().of(42).is_empty());
    reader.cancel().await.unwrap();
    drafter.cancel().await.unwrap();
}

/// A Grant stored with `draft` before 0.5.0 (`read draft send` in the
/// database) writes Drafts again without reconnecting, and never sends.
#[tokio::test]
async fn a_draft_grant_from_before_0_5_0_writes_drafts_again() {
    let server = start(vec![account(42, "Alice")]).await;
    let (client_id, tokens) = server.login_scoped(None, &[ALLOW]).await;
    sqlx::query("UPDATE grants SET scopes = 'read draft send', send_allow_list = ?")
        .bind(vec![9u8; 536])
        .execute(&server.pool)
        .await
        .unwrap();
    let old = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let names = tool_names(&old).await;
    assert!(names.contains(&"save_draft".to_string()), "{names:?}");
    assert!(!names.contains(&"send_message".to_string()), "{names:?}");
    assert!(instructions(&old).contains("Drafts-only access"));
    old.cancel().await.unwrap();
    let refreshed = refresh(&server, &client_id, &tokens, "read write").await;
    assert_eq!(refreshed["scope"], "read draft");
}

/// A Grant stored before ADR-0010 with `send` (and no `draft`) and a sealed
/// Send allow-list: it keeps reading, lists no write tool, every write call
/// and its `instructions` say to connect again, and a refresh says `read`.
#[tokio::test]
async fn a_grant_from_before_write_reads_only_and_is_told_to_connect_again() {
    let server = start(vec![account(42, "Alice")]).await;
    let (client_id, tokens) = server.login_scoped(None, &[ALLOW]).await;
    // As 0.4.0 stored a `send` Grant: its Scopes and a sealed list.
    sqlx::query("UPDATE grants SET scopes = 'read send', send_allow_list = ?")
        .bind(vec![9u8; 536])
        .execute(&server.pool)
        .await
        .unwrap();

    let old = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let said = instructions(&old);
    assert!(said.contains("Read-only access"), "{said}");
    assert!(said.contains("the user connects again"), "{said}");
    let names = tool_names(&old).await;
    assert!(names.contains(&"get_messages".to_string()));
    for name in WRITE_TOOLS {
        assert!(!names.contains(&name.to_string()), "{name}");
        let refused = old
            .call_tool(rmcp::model::CallToolRequestParams::new(name))
            .await
            .expect_err(name);
        assert!(
            refused
                .to_string()
                .contains("made before tg-mcp had it (it was granted `send` or `organize`), so it is read-only now: the user connects again"),
            "{name}: {refused}"
        );
    }
    let whoami = old
        .call_tool(rmcp::model::CallToolRequestParams::new("whoami"))
        .await
        .unwrap();
    assert_eq!(whoami.structured_content.unwrap()["id"], 42);
    old.cancel().await.unwrap();

    let refreshed = refresh(&server, &client_id, &tokens, "read write").await;
    assert_eq!(refreshed["scope"], "read");
}
