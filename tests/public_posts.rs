//! `search_messages` `public: true` (#167) through `/mcp`, on the fake's
//! model of `channels.searchPosts` (src/tg/fake.rs, `search_answer`): posts of
//! public channels, joined or not, by words or by a hashtag, within
//! `channels.checkSearchPostsFlood`'s free quota; Stars are never paid.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
    messages::RawHistoryMessage,
    search::PostsQuota,
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

/// A public channel the account is in.
const OWN_NEWS: ChatId = ChatId::Channel(301);
/// A public channel it isn't in.
const STRANGER: ChatId = ChatId::Channel(909);
/// A private group of the account's: never in a public search.
const FAMILY: ChatId = ChatId::Chat(404);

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

fn message(id: i32, text: &str) -> RawHistoryMessage {
    RawHistoryMessage {
        post_author: None,
        comments: None,
        id,
        date: 1_793_923_200 + id * 60,
        from: None,
        out: false,
        text: text.into(),
        media: None,
        reply_to: None,
        reply_elsewhere: None,
        forwarded: false,
        forwarded_from: None,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic: None,
    }
}

fn data() -> FakeData {
    FakeData::new(account(42, "Me"))
        .with_chats(vec![
            chat(OWN_NEWS, "Own News", ChatKind::Channel, Some("own_news")),
            chat(FAMILY, "Family", ChatKind::Group, None),
        ])
        .with_public(vec![chat(
            STRANGER,
            "Stranger News",
            ChatKind::Channel,
            Some("stranger_news"),
        )])
        .with_messages(
            OWN_NEWS,
            vec![message(1, "release notes #rust"), message(2, "weather")],
        )
        .with_messages(
            STRANGER,
            vec![
                message(3, "the release is out #Rust"),
                message(4, "#rustacean meetup"),
            ],
        )
        .with_messages(FAMILY, vec![message(5, "release party #rust")])
}

async fn client_for(data: FakeData) -> (common::TestServer, Client) {
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn search(client: &Client, arguments: Value) -> Result<Value, rmcp::ServiceError> {
    client
        .call_tool(
            CallToolRequestParams::new("search_messages")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map(|r| r.structured_content.expect("structured output"))
}

fn hits(page: &Value) -> Vec<(String, i64)> {
    page["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["chat"]["id"].as_str().unwrap().to_string(),
                h["id"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn invalid(result: Result<Value, rmcp::ServiceError>, case: &Value) -> String {
    match result {
        Err(rmcp::ServiceError::McpError(err)) => {
            assert_eq!(err.code, ErrorCode::INVALID_PARAMS, "{case}: {err:?}");
            err.message.to_string()
        }
        other => panic!("{case} was accepted: {other:?}"),
    }
}

#[tokio::test]
async fn a_public_search_finds_public_channel_posts_joined_or_not() {
    let (_server, client) = client_for(data()).await;
    let stranger = fake_issued_id(STRANGER);
    let own = fake_issued_id(OWN_NEWS);

    let page = search(&client, json!({ "query": "release", "public": true }))
        .await
        .unwrap();
    // Newest first; the private group's post is never in it.
    assert_eq!(hits(&page), [(stranger.clone(), 3), (own.clone(), 1)]);
    assert_eq!(
        page["hits"][0]["chat"],
        json!({ "id": stranger, "title": "Stranger News", "type": "channel", "joined": false })
    );
    assert!(page["hits"][1]["chat"].get("joined").is_none());

    // A hashtag: that tag, whatever its case, not a longer one.
    let page = search(&client, json!({ "query": "#rust", "public": true }))
        .await
        .unwrap();
    assert_eq!(hits(&page), [(stranger.clone(), 3), (own.clone(), 1)]);

    // The hit reads in context like any.
    let around = client
        .call_tool(
            CallToolRequestParams::new("get_messages").with_arguments(
                json!({ "chat_id": stranger, "around_id": 3, "limit": 3 })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert!(
        around
            .structured_content
            .unwrap()
            .to_string()
            .contains("the release is out")
    );

    // Without public, a search covers only the account's own chats.
    let page = search(&client, json!({ "query": "release" }))
        .await
        .unwrap();
    let chats: Vec<String> = hits(&page).into_iter().map(|(c, _)| c).collect();
    assert!(!chats.contains(&stranger), "{page}");
    assert!(chats.contains(&"chat:404".to_string()), "{page}");
}

#[tokio::test]
async fn public_pages_like_a_global_search() {
    let (_server, client) = client_for(data()).await;
    let first = search(
        &client,
        json!({ "query": "release", "public": true, "limit": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(hits(&first)[0].1, 3);
    let cursor = first["next_cursor"].as_str().expect("more").to_string();
    let next = search(
        &client,
        json!({ "query": "release", "public": true, "limit": 1, "cursor": cursor }),
    )
    .await
    .unwrap();
    assert_eq!(hits(&next)[0].1, 1);
    // The cursor is the public search's only.
    let message = invalid(
        search(
            &client,
            json!({ "query": "release", "limit": 1, "cursor": cursor }),
        )
        .await,
        &json!("global with a public cursor"),
    );
    assert!(message.contains("different search"), "{message}");
}

#[tokio::test]
async fn a_spent_free_quota_is_refused_with_its_reset_and_nothing_is_paid() {
    let mut spent = data();
    spent.posts_quota = Some(PostsQuota {
        query_is_free: false,
        total_daily: 10,
        remains: 0,
        wait_till: Some(1_893_456_000),
    });
    let (_server, client) = client_for(spent).await;
    let case = json!({ "query": "#rust", "public": true });
    let message = invalid(search(&client, case.clone()).await, &case);
    for needle in [
        "used up",
        "10 a day",
        "2030-01-01T00:00:00Z",
        "never pays",
        "without public",
    ] {
        assert!(message.contains(needle), "{needle}: {message}");
    }
    // The account's own search still works.
    search(&client, json!({ "query": "release" }))
        .await
        .unwrap();
}

#[tokio::test]
async fn public_combines_with_nothing_but_words_limit_and_cursor() {
    let (_server, client) = client_for(data()).await;
    for (extra, name) in [
        (json!({ "chat_id": fake_issued_id(OWN_NEWS) }), "chat_id"),
        (json!({ "from": "me" }), "from"),
        (json!({ "topic": 1 }), "topic"),
        (json!({ "chat_type": "channels" }), "chat_type"),
        (json!({ "archived": false }), "archived"),
        (json!({ "media": "photo" }), "media"),
        (json!({ "since": "2026-01-01" }), "since"),
        (json!({ "until": "2026-01-01" }), "until"),
    ] {
        let mut case = json!({ "query": "rust", "public": true });
        case.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let message = invalid(search(&client, case.clone()).await, &case);
        assert!(
            message.contains(name) && message.contains("public"),
            "{case}: {message}"
        );
    }
    let case = json!({ "query": " ", "public": true });
    assert!(invalid(search(&client, case.clone()).await, &case).contains("query is empty"));
    // The tool says so.
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "search_messages").unwrap();
    assert_eq!(
        tool.annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );
    let description = tool.description.as_deref().unwrap();
    for needle in [
        "public: true",
        "#hashtag",
        "joined: false",
        "never pays Stars",
    ] {
        assert!(description.contains(needle), "{needle}: {description}");
    }
    assert!(tool.input_schema["properties"]["public"].is_object());
}
