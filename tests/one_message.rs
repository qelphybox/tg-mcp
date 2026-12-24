//! Reading exactly one message (#189) through `/mcp` with rmcp's own client:
//! get_messages `message_id` returns that message alone, its text whole
//! (past the 1000-character cut of every other page, up to a 100000
//! character safety net), and for an album part the album's caption and
//! its other parts. A message the Chat doesn't have is an error.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, FakePicture, fake_issued_id},
    messages::{Media, MediaKind, RawHistoryMessage},
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ME: i64 = 42;
const ALICE: ChatId = ChatId::User(101);
const NEWS: ChatId = ChatId::Channel(500);
/// 2026-11-06T00:00:00Z
const DAY: i32 = 1_793_923_200;

fn chat(id: ChatId, title: &str, kind: ChatKind) -> ChatSummary {
    ChatSummary {
        id: id.to_string(),
        title: title.into(),
        kind,
        username: None,
        is_self: false,
        unread_count: 3,
        unread_mentions: 0,
        unread_reactions: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }
}

fn message(id: i32, text: &str, media: Option<Media>) -> RawHistoryMessage {
    RawHistoryMessage {
        post_author: None,
        id,
        date: DAY + id * 60,
        from: None,
        out: false,
        text: text.into(),
        media,
        reply_to: None,
        reply_elsewhere: None,
        forwarded: false,
        forwarded_from: None,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic: None,
        comments: None,
    }
}

fn photo() -> Option<Media> {
    Some(Media::from(MediaKind::Photo))
}

fn in_album(message_id: i32, album: i64) -> FakePicture {
    FakePicture {
        message_id,
        grouped_id: Some(album),
        sizes: None,
    }
}

/// A post of 2500 characters over several lines.
fn long_post() -> String {
    (0..25)
        .map(|line| format!("{line:02} {}", "x".repeat(96)))
        .collect::<Vec<_>>()
        .join("\n")
}

async fn client(news: Vec<RawHistoryMessage>) -> (common::TestServer, Client) {
    let data = FakeData::new(account(ME, "Me"))
        .with_chats(vec![
            chat(ALICE, "Alice", ChatKind::Private),
            chat(NEWS, "News", ChatKind::Channel),
        ])
        .with_messages(ALICE, vec![message(1, "hi", None)])
        .with_messages(NEWS, news)
        .with_pictures(
            NEWS,
            vec![
                in_album(20, 7),
                in_album(21, 7),
                in_album(22, 7),
                in_album(23, 8),
            ],
        );
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

fn news() -> Vec<RawHistoryMessage> {
    vec![
        message(10, "before", None),
        message(11, &long_post(), None),
        message(12, "after", None),
        message(20, "", photo()),
        message(21, "the album's caption", photo()),
        message(22, "", photo()),
        message(23, "another album", photo()),
        message(30, &"y".repeat(150_000), None),
    ]
}

async fn get(client: &Client, arguments: Value) -> Result<Value, rmcp::ServiceError> {
    client
        .call_tool(
            CallToolRequestParams::new("get_messages")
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

fn one(page: &Value) -> &Value {
    let messages = page["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "exactly one message: {page}");
    &messages[0]
}

#[tokio::test]
async fn a_long_post_comes_whole_and_alone() {
    let (_server, client) = client(news()).await;
    let channel = fake_issued_id(NEWS);
    let page = get(&client, json!({ "chat_id": channel, "message_id": 11 }))
        .await
        .unwrap();
    let post = one(&page);
    assert_eq!(post["id"], 11);
    assert_eq!(post["target"], true);
    assert_eq!(post["text"], long_post(), "no cut at 1000 characters");
    assert!(post.get("text_truncated").is_none());
    assert!(post.get("album_message_ids").is_none());
    assert!(page.get("next_before_id").is_none());
    assert!(page.get("next_after_id").is_none());
    // The same post in a window is cut, as before.
    let window = get(&client, json!({ "chat_id": channel, "around_id": 11 }))
        .await
        .unwrap();
    let cut = window["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == 11)
        .unwrap();
    assert_eq!(cut["text"].as_str().unwrap().chars().count(), 1000);
}

#[tokio::test]
async fn an_endless_text_stops_at_the_safety_net() {
    let (_server, client) = client(news()).await;
    let page = get(
        &client,
        json!({ "chat_id": fake_issued_id(NEWS), "message_id": 30 }),
    )
    .await
    .unwrap();
    let post = one(&page);
    assert_eq!(post["text"].as_str().unwrap().chars().count(), 100_000);
    assert_eq!(post["text_truncated"], true);
}

#[tokio::test]
async fn an_album_part_brings_the_caption_from_another_part() {
    let (_server, client) = client(news()).await;
    let page = get(
        &client,
        json!({ "chat_id": fake_issued_id(NEWS), "message_id": 22 }),
    )
    .await
    .unwrap();
    let part = one(&page);
    assert_eq!(part["id"], 22);
    assert_eq!(part["text"], "");
    assert_eq!(part["media"]["kind"], "photo");
    assert_eq!(part["album_caption"], "the album's caption");
    assert_eq!(
        part["album_message_ids"],
        json!([20, 21]),
        "not 23: another album"
    );
    // The part that carries the caption has it as its own text.
    let page = get(
        &client,
        json!({ "chat_id": fake_issued_id(NEWS), "message_id": 21 }),
    )
    .await
    .unwrap();
    let part = one(&page);
    assert_eq!(part["text"], "the album's caption");
    assert!(part.get("album_caption").is_none());
    assert_eq!(part["album_message_ids"], json!([20, 22]));
}

#[tokio::test]
async fn a_missing_message_is_an_error() {
    let (_server, client) = client(news()).await;
    let error = invalid_params(
        get(
            &client,
            json!({ "chat_id": fake_issued_id(NEWS), "message_id": 99 }),
        )
        .await,
    );
    assert!(error.starts_with("no message 99 in this chat"), "{error}");
    // Outside channels ids are the account's: Alice's message 1 is not in
    // the channel, and the channel's 10 is not Alice's.
    let error = invalid_params(
        get(
            &client,
            json!({ "chat_id": fake_issued_id(ALICE), "message_id": 10 }),
        )
        .await,
    );
    assert!(error.starts_with("no message 10 in this chat"), "{error}");
}

#[tokio::test]
async fn message_id_takes_nothing_but_chat_id() {
    let (_server, client) = client(news()).await;
    let channel = fake_issued_id(NEWS);
    for (other, value) in [
        ("around_id", json!(11)),
        ("before_id", json!(11)),
        ("after_id", json!(11)),
        ("limit", json!(5)),
        ("thread_of", json!(11)),
        ("since", json!("2026-11-06")),
        ("pinned_only", json!(true)),
        ("comments_of", json!(11)),
        ("audience_of", json!(11)),
    ] {
        let mut args = json!({ "chat_id": channel, "message_id": 11 });
        args[other] = value;
        let error = invalid_params(get(&client, args).await);
        assert!(
            error.starts_with(&format!("message_id can't be combined with {other}")),
            "{other}: {error}"
        );
    }
    let error = invalid_params(get(&client, json!({ "chat_id": channel, "message_id": 0 })).await);
    assert!(error.contains("message_id"), "{error}");
}

#[tokio::test]
async fn reading_one_message_marks_nothing_read() {
    let (_server, client) = client(news()).await;
    let channel = fake_issued_id(NEWS);
    get(&client, json!({ "chat_id": channel, "message_id": 11 }))
        .await
        .unwrap();
    let chats = client
        .call_tool(CallToolRequestParams::new("list_chats"))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let news = chats["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == channel)
        .unwrap();
    assert_eq!(news["unread_count"], 3, "still unread: {news}");
}
