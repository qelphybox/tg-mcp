//! send_message through the whole server (#46, ADR-0008, ADR-0010): a Grant
//! whose Consent turned writing on sends at once to any Chat a tool can name,
//! a group member it has no dialog with included; the same text isn't sent
//! twice within a minute, whichever MCP session asks; there is no
//! confirmation page any more; and the logs carry ids, never the text or a
//! Token.

mod common;

use std::{
    io::Write,
    sync::{Arc, Mutex, OnceLock},
};

use common::{TestServer, account, json, location, pkce, query, start_with};
use reqwest::{StatusCode, header};
use rmcp::{RoleClient, model::CallToolRequestParams, service::RunningService};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FIRST_SENT_ID, FakeData, FakeMember, FakeMembers, FakeRequirement, fake_issued_id},
    members::Role,
};

const ME: i64 = 42;
const ALICE: ChatId = ChatId::User(101);
/// One of the Account's chats too.
const BOB: ChatId = ChatId::User(102);
/// A group of the Account's.
const CLUB: ChatId = ChatId::Chat(300);
/// A member of the club the Account has no dialog with.
const CAROL: ChatId = ChatId::User(103);

fn chat(id: ChatId, title: &str, kind: ChatKind) -> ChatSummary {
    ChatSummary {
        id: id.to_string(),
        title: title.into(),
        kind,
        username: None,
        is_self: false,
        unread_count: 0,
        unread_mentions: 0,
        unread_reactions: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }
}

fn data() -> FakeData {
    FakeData::new(account(ME, "Me"))
        .with_chats(vec![
            chat(ALICE, "Alice", ChatKind::Private),
            chat(BOB, "Bob", ChatKind::Private),
            chat(CLUB, "Club", ChatKind::Group),
        ])
        .with_members(
            CLUB,
            FakeMembers {
                members: vec![FakeMember {
                    id: 103,
                    name: "Carol".into(),
                    username: None,
                    bot: false,
                    role: Role::Member,
                    detail: Default::default(),
                }],
                ..FakeMembers::default()
            },
        )
}

/// A Grant with `write`, through Consent: its access Token. Consent sets no
/// cookie besides the login's.
async fn grant(server: &TestServer) -> String {
    let client_id = server.register().await;
    let pkce = pkce();
    let (login_path, login_cookie) = server.start_authorize(&client_id, &pkce, "xyz").await;
    let consent_path = server.wait_logged_in(&login_path, &login_cookie).await;
    let res = server
        .post_form(
            &consent_path,
            &[("scope", "write"), ("decision", "allow")],
            Some(&login_cookie),
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    for cookie in res.headers().get_all(header::SET_COOKIE) {
        let cookie = cookie.to_str().unwrap();
        assert!(!cookie.starts_with("tgm_confirm"), "{cookie}");
    }
    let code = query(&location(&res), "code").expect("code in redirect");
    let (status, tokens) = json(server.exchange(&client_id, &code, &pkce.verifier).await).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    assert_eq!(tokens["scope"], "read write");
    tokens["access_token"].as_str().unwrap().to_string()
}

type Client = RunningService<RoleClient, rmcp::model::ClientConfig>;

async fn send(client: &Client, chat: ChatId, text: &str) -> Result<Value, String> {
    let arguments = json!({ "chat_id": fake_issued_id(chat), "text": text });
    client
        .call_tool(
            CallToolRequestParams::new("send_message")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map(|r| r.structured_content.expect("structured output"))
        .map_err(|err| err.to_string())
}

#[tokio::test]
async fn it_sends_at_once_once_only_anywhere_it_can_name_and_logs_ids_only() {
    let logs = captured_logs();
    let server = start_with(vec![data()]).await;
    let token = grant(&server).await;
    let client = server.mcp(&token).await;
    // Something no log line can contain by chance.
    let text = "**At once** e2e needle-7c1f9a";

    let sent = send(&client, ALICE, text).await.unwrap();
    assert_eq!(sent["status"], "sent", "{sent}");
    assert_eq!(sent["message_id"], FIRST_SENT_ID);
    // Another MCP session of the same Account: still a duplicate.
    let other = server.mcp(&token).await;
    let err = send(&other, ALICE, text).await.unwrap_err();
    assert!(
        err.contains(&format!("already sent: message {FIRST_SENT_ID}")),
        "{err}"
    );
    // Any chat of the Account, and a group member without a dialog: no rule
    // of ours about which (ADR-0010).
    send(&client, BOB, "to Bob needle-7c1f9a").await.unwrap();
    send(&client, CAROL, "to Carol needle-7c1f9a")
        .await
        .unwrap();
    let messages = server.connector.sent().of(ME);
    let to: Vec<ChatId> = messages.iter().map(|m| m.chat).collect();
    assert_eq!(to, [ALICE, BOB, CAROL], "each once");
    assert_eq!(messages[0].text.text, "At once e2e needle-7c1f9a");

    let logs = String::from_utf8_lossy(&logs.lock().unwrap()).into_owned();
    assert!(logs.contains("message sent"), "{logs}");
    assert!(
        logs.contains(&format!("message_id={FIRST_SENT_ID}")),
        "{logs}"
    );
    assert!(
        logs.contains("same text to the same chat within a minute: not sent again"),
        "{logs}"
    );
    assert!(!logs.contains("needle-7c1f9a"), "no text in the logs");
    assert!(!logs.contains(&token), "no Token in the logs");
    assert!(!logs.contains("tgm_"), "no Token or cookie in the logs");
    client.cancel().await.unwrap();
    other.cancel().await.unwrap();
}

#[tokio::test]
async fn a_recipient_who_charges_stars_or_wants_premium_gets_nothing_and_no_stars_are_spent() {
    const DAVE: ChatId = ChatId::User(104);
    const ERIN: ChatId = ChatId::User(105);
    let mut data = data()
        .with_requirement(DAVE, FakeRequirement::Stars(25))
        .with_requirement(ERIN, FakeRequirement::Premium);
    data.chats.extend([
        chat(DAVE, "Dave", ChatKind::Private),
        chat(ERIN, "Erin", ChatKind::Private),
    ]);
    let server = start_with(vec![data]).await;
    let client = server.mcp(&grant(&server).await).await;

    let err = send(&client, DAVE, "hi Dave").await.unwrap_err();
    for says in [
        "user:104",
        "charges 25 Stars per message",
        "never pays",
        "nothing was sent",
        "save_draft",
    ] {
        assert!(err.contains(says), "{says}: {err}");
    }
    let err = send(&client, ERIN, "hi Erin").await.unwrap_err();
    for says in ["user:105", "Premium", "nothing was sent"] {
        assert!(err.contains(says), "{says}: {err}");
    }
    assert!(server.connector.sent().of(ME).is_empty(), "nothing sent");
    // A refusal is no send: asking again is refused by Telegram again, not
    // by the duplicate guard as "already sent".
    let again = send(&client, DAVE, "hi Dave").await.unwrap_err();
    assert!(again.contains("charges 25 Stars"), "{again}");
    assert!(server.connector.sent().of(ME).is_empty(), "nothing sent");
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn there_is_no_confirmation_page() {
    let server = start_with(vec![data()]).await;
    let http = reqwest::Client::new();
    let page = server.url("/confirm/AAAAAAAAAAAAAAAAAAAAAA");
    let got = http.get(&page).send().await.unwrap();
    assert_eq!(got.status(), StatusCode::NOT_FOUND);
    let posted = http
        .post(&page)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(common::form(&[("csrf", "x"), ("decision", "send")]))
        .send()
        .await
        .unwrap();
    assert_eq!(posted.status(), StatusCode::NOT_FOUND);
}

/// Everything the server logs while this test binary runs.
fn captured_logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let sink = logs.clone();
        tracing_subscriber::fmt()
            // As in production (main.rs), and everything of ours.
            .with_env_filter("info,tg_mcp=trace,rmcp=info")
            .with_ansi(false)
            .with_writer(move || Sink(sink.clone()))
            .init();
        logs
    })
    .clone()
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
