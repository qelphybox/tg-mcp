//! A channel post's signature (#170) through `/mcp` with rmcp's own client:
//! get_messages shows `post_author` on a signed post, sanitised and cut, and
//! nothing on an unsigned one.

mod common;

use common::{account, start_with};
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
    messages::RawHistoryMessage,
};

const NEWS: ChatId = ChatId::Channel(202);
/// 2026-11-06T00:00:00Z
const DAY: i32 = 1_793_923_200;

fn message(id: i32, post_author: Option<String>) -> RawHistoryMessage {
    RawHistoryMessage {
        id,
        date: DAY + id * 60,
        from: None,
        out: false,
        text: format!("post {id}"),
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
        post_author,
    }
}

#[tokio::test]
async fn a_signed_post_names_its_author_and_an_unsigned_one_nobody() {
    let data = FakeData::new(account(42, "Me"))
        .with_chats(vec![ChatSummary {
            id: NEWS.to_string(),
            title: "News".into(),
            kind: ChatKind::Channel,
            username: None,
            is_self: false,
            unread_count: 0,
            unread_mentions: 0,
            unread_reactions: 0,
            pinned: false,
            muted: false,
            marked_unread: false,
            last_message: None,
        }])
        .with_messages(
            NEWS,
            vec![
                message(1, Some("Alice \u{200B}Editor".into())),
                message(2, None),
                message(3, Some("x".repeat(500))),
            ],
        );
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let page: Value = client
        .call_tool(
            CallToolRequestParams::new("get_messages").with_arguments(
                json!({ "chat_id": fake_issued_id(NEWS) })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let by_id = |id: i64| {
        page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by_id(1)["post_author"], "Alice Editor", "sanitised");
    assert_eq!(by_id(2).get("post_author"), None);
    assert_eq!(
        by_id(3)["post_author"].as_str().unwrap().chars().count(),
        64,
        "cut like a name"
    );
}
