//! One message's audience (#164) through `/mcp` with rmcp's own client:
//! get_messages `audience_of` says who read the account's message and when,
//! and who reacted with what; when Telegram doesn't tell, it says why
//! instead of answering with an empty list.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeAudience, FakeData, FakeRead, fake_issued_id},
    messages::{RawHistoryMessage, Reaction},
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ME: i64 = 42;
const ALICE: ChatId = ChatId::User(101);
const BOB: ChatId = ChatId::User(102);
const SHY: ChatId = ChatId::User(103);
const FAMILY: ChatId = ChatId::Chat(404);
const BIG: ChatId = ChatId::Channel(300);
/// A broadcast channel the account posts in.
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
        unread_count: 0,
        unread_mentions: 0,
        unread_reactions: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }
}

fn message(id: i32, from: Option<ChatId>) -> RawHistoryMessage {
    RawHistoryMessage {
        post_author: None,
        id,
        date: DAY + id * 60,
        from,
        out: from.is_none(),
        text: format!("message {id}"),
        media: None,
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

fn emoji(e: &str) -> Reaction {
    Reaction::Emoji(e.into())
}

async fn client() -> (common::TestServer, Client) {
    let data = FakeData::new(account(ME, "Me"))
        .with_chats(vec![
            chat(ALICE, "Alice", ChatKind::Private),
            chat(BOB, "Bob", ChatKind::Private),
            chat(SHY, "Shy", ChatKind::Private),
            chat(FAMILY, "Family", ChatKind::Group),
            chat(BIG, "Big", ChatKind::Supergroup),
            chat(NEWS, "News", ChatKind::Channel),
        ])
        .with_messages(NEWS, vec![message(7, None)])
        .with_messages(ALICE, vec![message(1, Some(ALICE)), message(2, None)])
        .with_messages(SHY, vec![message(3, None)])
        .with_messages(FAMILY, vec![message(4, None), message(5, Some(BOB))])
        .with_messages(BIG, vec![message(6, None)])
        .with_audience(
            ALICE,
            FakeAudience {
                message_id: 2,
                read: FakeRead::At(DAY + 300),
                reactions: Ok(vec![(ALICE, emoji("👍"), DAY + 320)]),
            },
        )
        .with_audience(
            SHY,
            FakeAudience {
                message_id: 3,
                read: FakeRead::Refused("USER_PRIVACY_RESTRICTED".into()),
                reactions: Ok(Vec::new()),
            },
        )
        .with_audience(
            FAMILY,
            FakeAudience {
                message_id: 4,
                read: FakeRead::Readers(vec![(ALICE, DAY + 400), (BOB, DAY + 500)]),
                reactions: Ok(vec![
                    (BOB, emoji("❤"), DAY + 510),
                    (ALICE, Reaction::Custom, DAY + 410),
                    (ALICE, emoji("🔥"), DAY + 405),
                ]),
            },
        )
        .with_audience(
            BIG,
            FakeAudience {
                message_id: 6,
                read: FakeRead::Refused("CHAT_TOO_BIG".into()),
                reactions: Ok(Vec::new()),
            },
        );
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn audience(client: &Client, arguments: Value) -> Result<Value, rmcp::ServiceError> {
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

fn at(seconds: i32) -> String {
    tg_mcp::tg::chats::rfc3339(seconds)
}

#[tokio::test]
async fn a_private_chat_says_when_the_other_side_read_it_and_who_reacted() {
    let (_server, client) = client().await;
    let page = audience(
        &client,
        json!({ "chat_id": fake_issued_id(ALICE), "audience_of": 2 }),
    )
    .await
    .unwrap();
    assert_eq!(page["messages"][0]["id"], 2);
    assert_eq!(page["messages"][0]["target"], true);
    assert_eq!(
        page["audience"],
        json!({
            "message_id": 2,
            "read_at": at(DAY + 300),
            "reactions": [
                { "id": fake_issued_id(ALICE), "name": "Alice", "emoji": "👍", "date": at(DAY + 320) },
            ],
            "reactions_total": 1,
        })
    );
}

#[tokio::test]
async fn a_small_group_lists_readers_and_reactors_with_dates() {
    let (_server, client) = client().await;
    let page = audience(
        &client,
        json!({ "chat_id": fake_issued_id(FAMILY), "audience_of": 4 }),
    )
    .await
    .unwrap();
    let audience = &page["audience"];
    assert_eq!(
        audience["read_by"],
        json!([
            { "id": fake_issued_id(ALICE), "name": "Alice", "date": at(DAY + 400) },
            { "id": fake_issued_id(BOB), "name": "Bob", "date": at(DAY + 500) },
        ])
    );
    assert_eq!(audience["reactions_total"], 3);
    assert_eq!(audience["reactions"][1]["emoji"], "custom");
    // Paged: one reactor at a time.
    let first = audience_page(&client, None).await;
    assert_eq!(first["reactions"][0]["id"], fake_issued_id(BOB));
    let cursor = first["reactions_cursor"].as_str().unwrap().to_string();
    let second = audience_page(&client, Some(&cursor)).await;
    assert_eq!(second["reactions"][0]["emoji"], "custom");
}

async fn audience_page(client: &Client, cursor: Option<&str>) -> Value {
    let mut args = json!({ "chat_id": fake_issued_id(FAMILY), "audience_of": 4, "limit": 1 });
    if let Some(c) = cursor {
        args["audience_cursor"] = json!(c);
    }
    audience(client, args).await.unwrap()["audience"].clone()
}

#[tokio::test]
async fn when_telegram_does_not_tell_the_answer_says_why() {
    let (_server, client) = client().await;
    let cases = [
        (SHY, 3, "hidden_by_them"),
        (BIG, 6, "group_too_big"),
        // Not the account's own message: only its own have read receipts.
        (ALICE, 1, "not_own_message"),
        (FAMILY, 5, "not_own_message"),
        // Telegram tells nobody who read a channel post.
        (NEWS, 7, "channel"),
    ];
    for (chat, id, why) in cases {
        let page = audience(
            &client,
            json!({ "chat_id": fake_issued_id(chat), "audience_of": id }),
        )
        .await
        .unwrap();
        let audience = &page["audience"];
        assert_eq!(audience["read_unknown"], why, "{chat} {id}: {audience}");
        assert_eq!(audience.get("read_by"), None, "{chat} {id}");
        assert_eq!(audience.get("read_at"), None, "{chat} {id}");
    }
}

#[tokio::test]
async fn audience_of_takes_limit_and_its_cursor_only() {
    let (_server, client) = client().await;
    let alice = fake_issued_id(ALICE);
    for (other, value) in [
        ("before_id", json!(2)),
        ("around_id", json!(2)),
        ("thread_of", json!(2)),
        ("pinned_only", json!(true)),
        ("comments_of", json!(2)),
        ("since", json!("2026-11-06")),
    ] {
        let mut args = json!({ "chat_id": alice, "audience_of": 2 });
        args[other] = value;
        let message = invalid_params(audience(&client, args).await);
        assert!(
            message.contains("audience_of") && message.contains(other),
            "{other}: {message}"
        );
    }
    let message = invalid_params(
        audience(&client, json!({ "chat_id": alice, "audience_cursor": "x" })).await,
    );
    assert!(message.contains("audience_of"), "{message}");
    let message =
        invalid_params(audience(&client, json!({ "chat_id": alice, "audience_of": 99 })).await);
    assert!(message.contains("99"), "{message}");
}
