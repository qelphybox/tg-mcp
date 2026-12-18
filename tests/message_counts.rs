//! get_chat_info `counts` (#168) through `/mcp` with rmcp's own client: how
//! many photos, videos, files, links, voice messages and so on a Chat has,
//! in a forum per Topic; absent without `counts`.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, FakeTopic, fake_issued_id},
    messages::{Media, MediaKind, RawHistoryMessage},
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const FAMILY: ChatId = ChatId::Chat(404);
const FORUM: ChatId = ChatId::Channel(505);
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

fn message(id: i32, kind: Option<MediaKind>, text: &str, topic: Option<i32>) -> RawHistoryMessage {
    RawHistoryMessage {
        post_author: None,
        id,
        date: DAY + id * 60,
        from: None,
        out: false,
        text: text.into(),
        media: kind.map(Media::from),
        reply_to: None,
        reply_elsewhere: None,
        forwarded: false,
        forwarded_from: None,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic,
        comments: None,
    }
}

fn family() -> Vec<RawHistoryMessage> {
    use MediaKind::*;
    let mut all: Vec<RawHistoryMessage> = [
        Some(Photo),
        Some(Photo),
        Some(Photo),
        Some(Video),
        Some(Document),
        Some(Voice),
        Some(Voice),
        Some(VideoNote),
        Some(Gif),
        Some(Audio),
        Some(Poll),
        None,
    ]
    .into_iter()
    .zip(1..)
    .map(|(kind, id)| message(id, kind, "", None))
    .collect();
    all.push(message(20, None, "see https://example.com", None));
    all.push(RawHistoryMessage {
        pinned: true,
        ..message(21, None, "pinned", None)
    });
    all
}

async fn client() -> (common::TestServer, Client) {
    use MediaKind::*;
    let data = FakeData::new(account(42, "Me"))
        .with_chats(vec![
            chat(FAMILY, "Family", ChatKind::Group),
            chat(FORUM, "Forum", ChatKind::Supergroup),
        ])
        .with_messages(FAMILY, family())
        .with_messages(
            FORUM,
            vec![
                message(2, Some(Photo), "", None),
                message(10, None, "[service message]", Some(10)),
                message(11, Some(Photo), "", Some(10)),
                message(12, Some(Photo), "", Some(10)),
            ],
        )
        .with_topics(
            FORUM,
            vec![FakeTopic::new(1, "General"), FakeTopic::new(10, "Releases")],
        );
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn info(client: &Client, arguments: Value) -> Result<Value, rmcp::ServiceError> {
    client
        .call_tool(
            CallToolRequestParams::new("get_chat_info")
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

#[tokio::test]
async fn counts_say_how_many_of_each_kind_a_chat_has() {
    let (_server, client) = client().await;
    let family = info(
        &client,
        json!({ "chat_id": fake_issued_id(FAMILY), "counts": true }),
    )
    .await
    .unwrap();
    assert_eq!(
        family["counts"],
        json!({
            "photos": 3,
            "videos": 1,
            "files": 1,
            "links": 1,
            "voice": 2,
            "video_notes": 1,
            "gifs": 1,
            "music": 1,
            "polls": 1,
            "pinned": 1,
        })
    );
}

#[tokio::test]
async fn without_counts_there_are_none() {
    let (_server, client) = client().await;
    let family = info(&client, json!({ "chat_id": fake_issued_id(FAMILY) }))
        .await
        .unwrap();
    assert_eq!(family.get("counts"), None);
}

#[tokio::test]
async fn in_a_forum_a_topic_counts_its_own() {
    let (_server, client) = client().await;
    let forum = fake_issued_id(FORUM);
    let whole = info(&client, json!({ "chat_id": forum, "counts": true }))
        .await
        .unwrap();
    assert_eq!(whole["counts"]["photos"], 3);
    let releases = info(
        &client,
        json!({ "chat_id": forum, "counts": true, "topic": 10 }),
    )
    .await
    .unwrap();
    assert_eq!(releases["counts"]["photos"], 2);
    assert_eq!(releases["counts"]["videos"], 0);
}

#[tokio::test]
async fn topic_needs_counts_and_a_forum() {
    let (_server, client) = client().await;
    let message = invalid_params(
        info(
            &client,
            json!({ "chat_id": fake_issued_id(FORUM), "topic": 10 }),
        )
        .await,
    );
    assert!(
        message.contains("topic") && message.contains("counts"),
        "{message}"
    );
    let message = invalid_params(
        info(
            &client,
            json!({ "chat_id": fake_issued_id(FAMILY), "counts": true, "topic": 10 }),
        )
        .await,
    );
    assert!(message.contains("forum"), "{message}");
}
