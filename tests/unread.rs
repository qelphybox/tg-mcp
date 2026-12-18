//! Unread mentions and reactions (#162) through `/mcp` with rmcp's own
//! client: list_chats counts them per Chat, get_messages `unread` reads only
//! those messages, and reading leaves them unread.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, FakeTopic, fake_issued_id},
    messages::RawHistoryMessage,
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ALICE: ChatId = ChatId::User(101);
/// A basic group: the account is mentioned in 3 and 7, got reactions on 4.
const FAMILY: ChatId = ChatId::Chat(404);
/// A forum: a mention in General (2) and one in Releases (11).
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

fn message(id: i32, topic: Option<i32>) -> RawHistoryMessage {
    RawHistoryMessage {
        post_author: None,
        comments: None,
        id,
        date: DAY + id * 60,
        from: None,
        out: false,
        text: format!("message {id}"),
        media: None,
        reply_to: None,
        reply_elsewhere: None,
        forwarded: false,
        forwarded_from: None,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic,
    }
}

fn data() -> FakeData {
    FakeData::new(account(42, "Me"))
        .with_chats(vec![
            chat(ALICE, "Alice", ChatKind::Private),
            chat(FAMILY, "Family", ChatKind::Group),
            chat(FORUM, "Forum", ChatKind::Supergroup),
        ])
        .with_messages(ALICE, vec![message(1, None)])
        .with_messages(FAMILY, (3..=9).map(|id| message(id, None)).collect())
        .with_unread_mentions(FAMILY, &[3, 7])
        .with_unread_reactions(FAMILY, &[4])
        .with_messages(
            FORUM,
            vec![
                message(2, None),
                message(10, Some(10)),
                message(11, Some(10)),
            ],
        )
        .with_topics(
            FORUM,
            vec![FakeTopic::new(1, "General"), FakeTopic::new(10, "Releases")],
        )
        .with_unread_mentions(FORUM, &[2, 11])
}

async fn client() -> (common::TestServer, Client) {
    let server = start_with(vec![data()]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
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

/// Each listed Chat's (unread_mentions, unread_reactions), absent as None.
async fn counts(client: &Client) -> Vec<(String, Option<i64>, Option<i64>)> {
    let page = call(client, "list_chats", json!({})).await.unwrap();
    page["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["title"].as_str().unwrap().to_string(),
                c["unread_mentions"].as_i64(),
                c["unread_reactions"].as_i64(),
            )
        })
        .collect()
}

#[tokio::test]
async fn list_chats_counts_unread_mentions_and_reactions_and_leaves_out_zeros() {
    let (_server, client) = client().await;
    assert_eq!(
        counts(&client).await,
        [
            ("Alice".into(), None, None),
            ("Family".into(), Some(2), Some(1)),
            ("Forum".into(), Some(2), None),
        ]
    );
}

#[tokio::test]
async fn unread_mentions_reads_exactly_those_messages_newest_first_and_pages() {
    let (_server, client) = client().await;
    let family = fake_issued_id(FAMILY);
    let page = call(
        &client,
        "get_messages",
        json!({ "chat_id": family, "unread": "mentions" }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&page), [7, 3]);
    assert!(page.get("next_before_id").is_none(), "{page}");

    let first = call(
        &client,
        "get_messages",
        json!({ "chat_id": family, "unread": "mentions", "limit": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&first), [7]);
    assert_eq!(first["next_before_id"], 7);
    let second = call(
        &client,
        "get_messages",
        json!({ "chat_id": family, "unread": "mentions", "limit": 1, "before_id": 7 }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&second), [3]);

    let reactions = call(
        &client,
        "get_messages",
        json!({ "chat_id": family, "unread": "reactions" }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&reactions), [4]);
}

/// The trait has no way to mark them read (that is
/// `messages.readMentions` / `readReactions`, a write of #94): the grammers
/// test `unread_mentions_and_reactions_are_read_without_marking_them_read`
/// checks the real adapter sends neither. Here: the counts list_chats shows
/// don't move.
#[tokio::test]
async fn reading_them_leaves_them_unread() {
    let (_server, client) = client().await;
    let before = counts(&client).await;
    for unread in ["mentions", "reactions"] {
        call(
            &client,
            "get_messages",
            json!({ "chat_id": fake_issued_id(FAMILY), "unread": unread }),
        )
        .await
        .unwrap();
    }
    assert_eq!(counts(&client).await, before);
}

#[tokio::test]
async fn in_a_forum_topic_narrows_them_to_one_topic() {
    let (_server, client) = client().await;
    let forum = fake_issued_id(FORUM);
    let all = call(
        &client,
        "get_messages",
        json!({ "chat_id": forum, "unread": "mentions" }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&all), [11, 2]);
    let releases = call(
        &client,
        "get_messages",
        json!({ "chat_id": forum, "unread": "mentions", "topic": 10 }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&releases), [11]);
    assert_eq!(releases["topics"]["10"], "Releases");
}

#[tokio::test]
async fn unread_goes_with_limit_before_id_and_topic_only() {
    let (_server, client) = client().await;
    let family = fake_issued_id(FAMILY);
    for (other, value) in [
        ("around_id", json!(5)),
        ("after_id", json!(5)),
        ("thread_of", json!(5)),
        ("since", json!("2026-11-06")),
        ("until", json!("2026-11-06")),
        ("pinned_only", json!(true)),
        ("comments_of", json!(5)),
    ] {
        let mut args = json!({ "chat_id": family, "unread": "mentions" });
        args[other] = value;
        let message = invalid_params(call(&client, "get_messages", args).await);
        assert!(
            message.contains("unread") && message.contains(other),
            "{other}: {message}"
        );
    }
    // A value outside the schema's enum: rmcp refuses it before the tool runs.
    let result = client
        .call_tool(
            CallToolRequestParams::new("get_messages").with_arguments(
                json!({ "chat_id": family, "unread": "replies" })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(format!("{:?}", result.content).contains("unknown variant"));
}

#[tokio::test]
async fn unread_only_lists_chats_whose_news_are_only_mentions_or_reactions() {
    let (_server, client) = client().await;
    // No chat has an unread message: Family and Forum have only mentions
    // and reactions, which reactions don't even count as unread.
    let page = call(&client, "list_chats", json!({ "unread_only": true }))
        .await
        .unwrap();
    let titles: Vec<&str> = page["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Family", "Forum"]);
}
