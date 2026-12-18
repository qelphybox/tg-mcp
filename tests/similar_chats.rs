//! get_chat_info `similar: true` (#171) through `/mcp`, on the fake's model
//! of `channels.getChannelRecommendations` and `bots.getBotRecommendations`:
//! recommended channels or bots, each once, capped, `joined: false` for a
//! public channel the account isn't in; any other kind of chat is invalid
//! params.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const NEWS: ChatId = ChatId::Channel(301);
const OWN_TECH: ChatId = ChatId::Channel(302);
const STRANGER: ChatId = ChatId::Channel(909);
const HELPER_BOT: ChatId = ChatId::User(501);
const OTHER_BOT: ChatId = ChatId::User(502);
const ALICE: ChatId = ChatId::User(101);
const TEAM: ChatId = ChatId::Channel(401);

fn chat(id: ChatId, title: &str, kind: ChatKind, username: Option<&str>) -> ChatSummary {
    ChatSummary {
        id: id.to_string(),
        title: title.into(),
        kind,
        username: username.map(str::to_string),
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
    let many: Vec<ChatSummary> = (1..=30)
        .map(|i| {
            chat(
                ChatId::Channel(1000 + i),
                &format!("Many {i} {}", "x".repeat(300)),
                ChatKind::Channel,
                Some(&format!("many_{i}")),
            )
        })
        .collect();
    FakeData::new(account(42, "Me"))
        .with_chats(vec![
            chat(NEWS, "News", ChatKind::Channel, Some("news")),
            chat(OWN_TECH, "Tech", ChatKind::Channel, Some("tech")),
            chat(HELPER_BOT, "Helper", ChatKind::Bot, Some("helper_bot")),
            chat(ALICE, "Alice", ChatKind::Private, None),
            chat(TEAM, "Team", ChatKind::Supergroup, None),
        ])
        .with_public(
            [
                chat(
                    STRANGER,
                    "Stranger News",
                    ChatKind::Channel,
                    Some("stranger_news"),
                ),
                chat(OTHER_BOT, "Other", ChatKind::Bot, Some("other_bot")),
            ]
            .into_iter()
            .chain(many.clone())
            .collect(),
        )
        .with_recommendations(NEWS, vec![STRANGER, OWN_TECH, STRANGER])
        .with_recommendations(HELPER_BOT, vec![OTHER_BOT])
        .with_recommendations(
            OWN_TECH,
            (1..=30).map(|i| ChatId::Channel(1000 + i)).collect(),
        )
}

async fn client() -> (common::TestServer, Client) {
    let server = start_with(vec![data()]).await;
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

#[tokio::test]
async fn a_channel_lists_similar_channels_marked_when_not_joined() {
    let (_server, client) = client().await;
    let news = fake_issued_id(NEWS);
    let plain = info(&client, json!({ "chat_id": news })).await.unwrap();
    assert!(plain.get("similar").is_none(), "only when asked for");

    let found = info(&client, json!({ "chat_id": news, "similar": true }))
        .await
        .unwrap();
    assert_eq!(
        found["similar"],
        json!([
            {
                "id": fake_issued_id(STRANGER),
                "title": "Stranger News",
                "type": "channel",
                "username": "stranger_news",
                "joined": false,
            },
            {
                "id": fake_issued_id(OWN_TECH),
                "title": "Tech",
                "type": "channel",
                "username": "tech",
            },
        ]),
        "each once, Telegram's order"
    );
    // A recommendation reads without joining.
    client
        .call_tool(
            CallToolRequestParams::new("get_chat_info").with_arguments(
                json!({ "chat_id": fake_issued_id(STRANGER) })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_bot_lists_similar_bots() {
    let (_server, client) = client().await;
    let found = info(
        &client,
        json!({ "chat_id": fake_issued_id(HELPER_BOT), "similar": true }),
    )
    .await
    .unwrap();
    assert_eq!(
        found["similar"],
        json!([{
            "id": fake_issued_id(OTHER_BOT),
            "title": "Other",
            "type": "bot",
            "username": "other_bot",
        }])
    );
}

#[tokio::test]
async fn similar_is_capped_and_titles_are_cut() {
    let (_server, client) = client().await;
    let found = info(
        &client,
        json!({ "chat_id": fake_issued_id(OWN_TECH), "similar": true }),
    )
    .await
    .unwrap();
    let similar = found["similar"].as_array().unwrap();
    assert_eq!(similar.len(), 20);
    assert!(
        similar
            .iter()
            .all(|c| c["title"].as_str().unwrap().chars().count() <= 128)
    );
}

#[tokio::test]
async fn other_kinds_of_chat_are_invalid_params() {
    let (_server, client) = client().await;
    for chat in [ALICE, TEAM] {
        match info(
            &client,
            json!({ "chat_id": fake_issued_id(chat), "similar": true }),
        )
        .await
        {
            Err(rmcp::ServiceError::McpError(err)) => {
                assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "{chat}");
                assert!(err.message.contains("channels and bots"), "{err:?}");
            }
            other => panic!("{chat}: {other:?}"),
        }
    }
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "get_chat_info").unwrap();
    assert_eq!(
        tool.annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );
    assert!(tool.input_schema["properties"]["similar"].is_object());
    let output = serde_json::to_string(tool.output_schema.as_ref().unwrap()).unwrap();
    assert!(output.contains("\"similar\""), "{output}");
    assert!(
        tool.description
            .as_deref()
            .unwrap()
            .contains("similar: true")
    );
}

#[tokio::test]
async fn a_reading_flood_says_how_long() {
    let mut flooded = data();
    flooded.flood_wait = Some(300);
    let server = start_with(vec![flooded]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    let message = info(
        &client,
        json!({ "chat_id": fake_issued_id(NEWS), "similar": true }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(message.contains("wait 300 s"), "{message}");
}
