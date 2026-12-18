//! Saved Messages as Topics (#163) through `/mcp` with rmcp's own client:
//! get_chat_info on Saved Messages lists where its messages came from
//! (`saved_dialogs`), and get_messages `saved_from` reads one of them.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
    messages::RawHistoryMessage,
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ME: i64 = 42;
const SAVED: ChatId = ChatId::User(ME);
const ALICE: ChatId = ChatId::User(101);
const NEWS: ChatId = ChatId::Channel(202);
/// 2026-11-06T00:00:00Z
const DAY: i32 = 1_793_923_200;

fn chat(id: ChatId, title: &str, kind: ChatKind) -> ChatSummary {
    ChatSummary {
        unread_reactions: 0,
        unread_mentions: 0,
        id: id.to_string(),
        title: title.into(),
        kind,
        username: None,
        is_self: id == SAVED,
        unread_count: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }
}

/// Message `id` of Saved Messages, saved from `from` (`None`: a note of the
/// account's own), as Telegram sends it there.
fn saved(id: i32, from: Option<ChatId>) -> RawHistoryMessage {
    RawHistoryMessage {
        post_author: None,
        id,
        date: DAY + id * 60,
        from: Some(SAVED),
        out: false,
        text: format!("saved {id}"),
        media: None,
        reply_to: None,
        reply_elsewhere: None,
        forwarded: from.is_some(),
        forwarded_from: from,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic: None,
        comments: None,
    }
}

async fn client_with(data: FakeData) -> (common::TestServer, Client) {
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn client() -> (common::TestServer, Client) {
    client_with(
        FakeData::new(account(ME, "Me"))
            .with_chats(vec![
                chat(SAVED, "Saved Messages", ChatKind::Private),
                chat(ALICE, "Alice", ChatKind::Private),
                chat(NEWS, "News", ChatKind::Channel),
            ])
            .with_messages(
                SAVED,
                vec![
                    saved(1, None),
                    saved(2, Some(ALICE)),
                    saved(3, Some(NEWS)),
                    saved(4, Some(ALICE)),
                ],
            )
            .with_messages(ALICE, vec![saved(5, None)]),
    )
    .await
}

async fn call(client: &Client, tool: &str, arguments: Value) -> Result<Value, rmcp::ServiceError> {
    client
        .call_tool(
            CallToolRequestParams::new(tool.to_string())
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map(|r| r.structured_content.expect("structured output"))
}

fn invalid_params(result: Result<Value, rmcp::ServiceError>) -> String {
    match result {
        Err(rmcp::ServiceError::McpError(e)) if e.code == ErrorCode::INVALID_PARAMS => {
            e.message.to_string()
        }
        other => panic!("expected invalid_params, got {other:?}"),
    }
}

fn ids(page: &Value) -> Vec<i64> {
    page["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}

fn at(id: i32) -> String {
    tg_mcp::tg::chats::rfc3339(DAY + id * 60)
}

#[tokio::test]
async fn saved_messages_lists_where_its_messages_came_from_most_recent_first() {
    let (_server, client) = client().await;
    let info = call(
        &client,
        "get_chat_info",
        json!({ "chat_id": fake_issued_id(SAVED) }),
    )
    .await
    .unwrap();
    assert_eq!(
        info["saved_dialogs"],
        json!([
            { "chat_id": fake_issued_id(ALICE), "title": "Alice", "last_message_date": at(4) },
            { "chat_id": fake_issued_id(NEWS), "title": "News", "last_message_date": at(3) },
            { "chat_id": fake_issued_id(SAVED), "title": "Saved Messages", "is_self": true, "last_message_date": at(1) },
        ])
    );
    assert_eq!(info.get("saved_dialogs_truncated"), None);
    // Any other chat has none.
    let alice = call(
        &client,
        "get_chat_info",
        json!({ "chat_id": fake_issued_id(ALICE) }),
    )
    .await
    .unwrap();
    assert_eq!(alice.get("saved_dialogs"), None);
}

#[tokio::test]
async fn saved_from_reads_the_messages_saved_from_one_chat_paged() {
    let (_server, client) = client().await;
    let saved = fake_issued_id(SAVED);
    let page = call(
        &client,
        "get_messages",
        json!({ "chat_id": saved, "saved_from": fake_issued_id(ALICE) }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&page), [4, 2]);
    let first = call(
        &client,
        "get_messages",
        json!({ "chat_id": saved, "saved_from": fake_issued_id(ALICE), "limit": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&first), [4]);
    assert_eq!(first["next_before_id"], 4);
    let second = call(
        &client,
        "get_messages",
        json!({ "chat_id": saved, "saved_from": fake_issued_id(ALICE), "limit": 1, "before_id": 4 }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&second), [2]);
    // The account's own notes.
    let notes = call(
        &client,
        "get_messages",
        json!({ "chat_id": saved, "saved_from": saved }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&notes), [1]);
}

#[tokio::test]
async fn saved_from_on_another_chat_or_with_other_filters_is_an_error() {
    let (_server, client) = client().await;
    let message = invalid_params(
        call(
            &client,
            "get_messages",
            json!({ "chat_id": fake_issued_id(ALICE), "saved_from": fake_issued_id(NEWS) }),
        )
        .await,
    );
    assert!(
        message.contains("saved_from") && message.contains("Saved Messages"),
        "{message}"
    );
    for (other, value) in [
        ("around_id", json!(2)),
        ("after_id", json!(2)),
        ("thread_of", json!(2)),
        ("since", json!("2026-11-06")),
        ("pinned_only", json!(true)),
        ("topic", json!(1)),
        ("comments_of", json!(2)),
        ("unread", json!("mentions")),
    ] {
        let mut args =
            json!({ "chat_id": fake_issued_id(SAVED), "saved_from": fake_issued_id(ALICE) });
        args[other] = value;
        let message = invalid_params(call(&client, "get_messages", args).await);
        assert!(
            message.contains("saved_from") && message.contains(other),
            "{other}: {message}"
        );
    }
}

#[tokio::test]
async fn a_long_list_is_capped_and_says_so() {
    let senders: Vec<ChatId> = (1..=60).map(|n| ChatId::User(1000 + n)).collect();
    let mut chats = vec![chat(SAVED, "Saved Messages", ChatKind::Private)];
    chats.extend(
        senders
            .iter()
            .map(|&s| chat(s, &format!("Sender {s}"), ChatKind::Private)),
    );
    let (_server, client) = client_with(
        FakeData::new(account(ME, "Me"))
            .with_chats(chats)
            .with_messages(
                SAVED,
                senders
                    .iter()
                    .zip(1..)
                    .map(|(&s, id)| saved(id, Some(s)))
                    .collect(),
            ),
    )
    .await;
    let info = call(
        &client,
        "get_chat_info",
        json!({ "chat_id": fake_issued_id(SAVED) }),
    )
    .await
    .unwrap();
    assert_eq!(info["saved_dialogs"].as_array().unwrap().len(), 50);
    assert_eq!(info["saved_dialogs_truncated"], true);
}
