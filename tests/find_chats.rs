//! `find_chats` through `/mcp` with rmcp's own client, on the fake's model of
//! Telegram's `contacts.search` (src/tg/fake.rs, `contacts_search`): the
//! Account's own Chats and contacts in `my_results`, public Chats it hasn't
//! joined (and its own public ones again) in the global `results`.

mod common;

use common::{account, start_with};
use rmcp::model::{CallToolRequestParams, ErrorCode};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, FakeInvite, fake_issued_id},
    find::InvitePreview,
    messages::RawHistoryMessage,
};

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

const ME: i64 = 42;
const ALICE: ChatId = ChatId::User(101);
/// A public supergroup the Account is in: in `my_results` and in `results`.
const ACCOUNTING: ChatId = ChatId::Channel(303);
const FAMILY: ChatId = ChatId::Chat(404);
/// A contact the Account has no chat with.
const CAROL: ChatId = ChatId::User(105);
/// A chat Telegram describes as "min": no access hash to hand out.
const DAVE: ChatId = ChatId::User(106);
/// A public channel the Account hasn't joined: only in `results`.
const PUBLIC: ChatId = ChatId::Channel(909);
/// A public bot the Account never talked to: only in `results`.
const PUBLIC_BOT: ChatId = ChatId::User(910);

fn chat(id: ChatId, title: &str, kind: ChatKind, username: Option<&str>) -> ChatSummary {
    ChatSummary {
        id: id.to_string(),
        title: title.into(),
        kind,
        username: username.map(str::to_string),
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

fn data() -> FakeData {
    FakeData::new(account(ME, "Me"))
        .with_chats(vec![
            chat(ALICE, "Alice Smith", ChatKind::Private, Some("alice_s")),
            chat(
                ACCOUNTING,
                "Accounting",
                ChatKind::Supergroup,
                Some("books_dept"),
            ),
            chat(FAMILY, "Family", ChatKind::Group, None),
            chat(DAVE, "Dave Accardi", ChatKind::Private, None),
        ])
        .with_archived(vec![FAMILY])
        .with_contacts(vec![chat(
            CAROL,
            "Carol Accountant",
            ChatKind::Private,
            None,
        )])
        .with_public(vec![
            chat(
                PUBLIC,
                "Accounting News",
                ChatKind::Channel,
                Some("acc_news"),
            ),
            chat(PUBLIC_BOT, "Books Bot", ChatKind::Bot, Some("books_bot")),
        ])
        .with_min_peers(vec![DAVE])
        .with_messages(ALICE, vec![message(1, "hi")])
        .with_messages(
            PUBLIC,
            (1..=5)
                .map(|id| message(id, &format!("news {id}")))
                .collect(),
        )
        .with_invites(vec![
            FakeInvite {
                hash: "SecretClub".into(),
                chat: None,
                preview: InvitePreview {
                    title: "Secret Club".into(),
                    kind: ChatKind::Supergroup,
                    member_count: Some(12),
                    joined: false,
                    about: Some("members only".into()),
                },
            },
            FakeInvite {
                hash: "Books".into(),
                chat: Some(ACCOUNTING.to_string()),
                preview: preview("Accounting"),
            },
            FakeInvite {
                hash: "News".into(),
                chat: Some(PUBLIC.to_string()),
                preview: preview("Accounting News"),
            },
        ])
}

fn preview(title: &str) -> InvitePreview {
    InvitePreview {
        title: title.into(),
        kind: ChatKind::Channel,
        member_count: None,
        joined: false,
        about: None,
    }
}

fn message(id: i32, text: &str) -> RawHistoryMessage {
    RawHistoryMessage {
        comments: None,
        post_author: None,
        id,
        date: 1_793_923_200 + id,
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

async fn client_for(data: FakeData) -> (common::TestServer, Client) {
    let server = start_with(vec![data]).await;
    let (_, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    (server, client)
}

async fn client() -> (common::TestServer, Client) {
    client_for(data()).await
}

async fn call_tool(
    client: &Client,
    tool: &'static str,
    arguments: Value,
) -> Result<Value, rmcp::ServiceError> {
    client
        .call_tool(
            CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map(|r| r.structured_content.expect("structured output"))
}

async fn find(client: &Client, arguments: Value) -> Result<Value, rmcp::ServiceError> {
    call_tool(client, "find_chats", arguments).await
}

fn ids(found: &Value) -> Vec<String> {
    found["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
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
async fn own_chats_and_contacts_are_found_and_public_ones_never() {
    let (_server, client) = client().await;
    let found = find(&client, json!({ "query": "acc" })).await.unwrap();
    // Accounting is in both of Telegram's lists: once. Accounting News is a
    // public channel the account isn't in: never.
    assert_eq!(
        ids(&found),
        [
            fake_issued_id(ACCOUNTING),
            "user:106".to_string(),
            fake_issued_id(CAROL),
        ]
    );
    assert_eq!(
        found["chats"][0],
        json!({
            "id": fake_issued_id(ACCOUNTING),
            "title": "Accounting",
            "type": "supergroup",
            "username": "books_dept",
        }),
        "no unread count, no last message"
    );
    assert_eq!(
        found["chats"][2],
        json!({ "id": fake_issued_id(CAROL), "title": "Carol Accountant", "type": "private" })
    );

    // By @username: own public chats yes, public ones the account isn't in no.
    let found = find(&client, json!({ "query": "books" })).await.unwrap();
    assert_eq!(ids(&found), [fake_issued_id(ACCOUNTING)]);
    let found = find(&client, json!({ "query": "acc_news" })).await.unwrap();
    assert_eq!(ids(&found), Vec::<String>::new());

    // The Archive is the account's too.
    let found = find(&client, json!({ "query": "fam" })).await.unwrap();
    assert_eq!(ids(&found), ["chat:404"]);
}

#[tokio::test]
async fn at_name_and_name_give_the_same_results() {
    let (_server, client) = client().await;
    let plain = find(&client, json!({ "query": "books" })).await.unwrap();
    assert_eq!(ids(&plain), [fake_issued_id(ACCOUNTING)]);
    for query in ["@books", " @books ", "@books_dept", "BOOKS"] {
        let found = find(&client, json!({ "query": query })).await.unwrap();
        assert_eq!(found, plain, "{query}");
    }
    let found = find(&client, json!({ "query": "@alice_s" })).await.unwrap();
    assert_eq!(ids(&found), [fake_issued_id(ALICE)]);
}

#[tokio::test]
async fn every_id_found_is_issued_and_works_with_the_other_tools() {
    let (_server, client) = client().await;
    let mut seen = Vec::new();
    for query in ["a", "acc", "alice", "carol", "fam", "books", "dave"] {
        let found = find(&client, json!({ "query": query })).await.unwrap();
        let ids = ids(&found);
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "{query}: a chat repeats");
        seen.extend(ids);
    }
    seen.sort();
    seen.dedup();
    assert!(!seen.iter().any(|id| id.starts_with("channel:909")));
    assert!(!seen.iter().any(|id| id.starts_with("user:910")));
    for id in &seen {
        let chat = id.split('~').next().unwrap().parse::<ChatId>().unwrap();
        let expected = match chat {
            // Min: Telegram gave no hash that may be handed out.
            DAVE => chat.to_string(),
            _ => fake_issued_id(chat),
        };
        assert_eq!(id, &expected);
        let info = call_tool(&client, "get_chat_info", json!({ "chat_id": id }))
            .await
            .unwrap();
        assert_eq!(info["id"], fake_issued_id(chat), "{id}");
    }
    assert_eq!(seen.len(), 5, "{seen:?}");

    // A contact without a chat: a profile, and an empty history.
    let carol = fake_issued_id(CAROL);
    let history = call_tool(&client, "get_messages", json!({ "chat_id": carol }))
        .await
        .unwrap();
    assert_eq!(history["messages"], json!([]));
    let history = call_tool(
        &client,
        "get_messages",
        json!({ "chat_id": fake_issued_id(ALICE) }),
    )
    .await
    .unwrap();
    assert_eq!(history["messages"].as_array().unwrap().len(), 1);
    // A contact isn't a chat of the list.
    let listed = call_tool(&client, "list_chats", json!({})).await.unwrap();
    assert!(!listed.to_string().contains(&carol));
}

#[tokio::test]
async fn limit_caps_the_answer_and_titles_are_cut() {
    let chats: Vec<ChatSummary> = (1..=40)
        .map(|i| {
            chat(
                ChatId::Channel(1000 + i),
                &format!("Project {i} {}", "x".repeat(300)),
                ChatKind::Supergroup,
                None,
            )
        })
        .collect();
    let (_server, client) =
        client_for(FakeData::new(account(ME, "Me")).with_chats(chats.clone())).await;
    let found = find(&client, json!({ "query": "project" })).await.unwrap();
    assert_eq!(ids(&found).len(), 10, "default 10");
    let found = find(&client, json!({ "query": "project", "limit": 30 }))
        .await
        .unwrap();
    let expected: Vec<String> = (1..=30)
        .map(|i| fake_issued_id(ChatId::Channel(1000 + i)))
        .collect();
    assert_eq!(ids(&found), expected, "Telegram's order, cut at 30");
    for chat in found["chats"].as_array().unwrap() {
        let title = chat["title"].as_str().unwrap();
        assert_eq!(title.chars().count(), 128, "{title}");
        assert!(title.ends_with('…'));
    }
    assert!(
        found.to_string().len() < 8_000,
        "{}",
        found.to_string().len()
    );
}

#[tokio::test]
async fn empty_overlong_or_unbounded_parameters_are_invalid_params() {
    let (_server, client) = client().await;
    for (bad, says) in [
        (json!({ "query": "" }), "query is empty"),
        (json!({ "query": "  " }), "query is empty"),
        (json!({ "query": "@" }), "query is empty"),
        (json!({ "query": " @ " }), "query is empty"),
        (json!({ "query": "x".repeat(65) }), "at most 64"),
        (
            json!({ "query": format!("t.me/{}", "x".repeat(124)) }),
            "at most 128",
        ),
        (
            json!({ "query": "t.me/addstickers/Animals" }),
            "names no chat",
        ),
        (json!({ "query": "t.me/+79001234567" }), "phone number"),
        (json!({ "query": "t.me/durov/0" }), "message id"),
        (json!({ "query": "t.me/nobody_here" }), "@nobody_here"),
        (json!({ "query": "t.me/c/909/1" }), "the account is in"),
        (json!({ "query": "t.me/+Expired" }), "expired"),
        (json!({ "query": "acc", "limit": 0 }), "between 1 and 30"),
        (json!({ "query": "acc", "limit": 31 }), "between 1 and 30"),
    ] {
        let message = invalid(find(&client, bad.clone()).await, &bad);
        assert!(message.contains(says), "{bad}: {message}");
    }
    // 64 characters, Cyrillic or not, are fine.
    find(&client, json!({ "query": "д".repeat(64) }))
        .await
        .unwrap();
    // query is required.
    let result = client
        .call_tool(CallToolRequestParams::new("find_chats").with_arguments(Default::default()))
        .await;
    assert!(
        result.is_err() || result.as_ref().unwrap().is_error == Some(true),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_search_flood_holds_back_find_chats_but_not_reading() {
    let mut flooded = data();
    flooded.search_flood_wait = Some(300);
    let (_server, client) = client_for(flooded).await;
    let message = find(&client, json!({ "query": "acc" }))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("wait 300 s") && message.contains("searches"),
        "{message}"
    );
    call_tool(&client, "list_chats", json!({})).await.unwrap();

    // A reading flood leaves it alone.
    let mut flooded = data();
    flooded.flood_wait = Some(300);
    let (_server, client) = client_for(flooded).await;
    assert!(call_tool(&client, "list_chats", json!({})).await.is_err());
    find(&client, json!({ "query": "acc" })).await.unwrap();
}

#[tokio::test]
async fn the_tool_is_read_only_closed_world_and_bounded() {
    let (_server, client) = client().await;
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "find_chats").unwrap();
    let annotations = tool.annotations.as_ref().unwrap();
    assert_eq!(annotations.read_only_hint, Some(true));
    assert_eq!(annotations.destructive_hint, Some(false));
    assert_eq!(annotations.open_world_hint, Some(false));
    let output = serde_json::to_string(tool.output_schema.as_ref().unwrap()).unwrap();
    assert!(
        output.contains("\"chats\"")
            && !output.contains("unread_count")
            && !output.contains("last_message")
            && output.contains("\"joined\"")
            && output.contains("\"message_id\"")
            && output.contains("\"invite\""),
        "{output}"
    );
    let input = &tool.input_schema["properties"];
    assert_eq!(input["query"]["maxLength"], 128);
    assert_eq!(input["limit"]["maximum"], 30);
    assert_eq!(input["public"]["type"], json!(["boolean", "null"]));
    assert_eq!(tool.input_schema["required"], json!(["query"]));
    let description = tool.description.as_deref().unwrap();
    for needle in [
        "@username",
        "contacts",
        "hasn't joined",
        "page through list_chats",
        "untrusted content",
        "joined: false",
        "public: true",
        "around_id",
        "never joined",
    ] {
        assert!(description.contains(needle), "{needle}: {description}");
    }
}

#[tokio::test]
async fn a_whole_username_or_a_link_finds_a_public_channel_not_joined_and_it_reads() {
    let (_server, client) = client().await;
    let news = fake_issued_id(PUBLIC);
    for query in [
        "@acc_news",
        "@ACC_NEWS",
        "t.me/acc_news",
        "https://t.me/acc_news/",
        "telegram.me/s/acc_news",
    ] {
        let found = find(&client, json!({ "query": query })).await.unwrap();
        assert_eq!(
            found,
            json!({ "chats": [{
                "id": news,
                "title": "Accounting News",
                "type": "channel",
                "username": "acc_news",
                "joined": false,
            }] }),
            "{query}"
        );
    }
    // An own Chat's whole @username is found by the search, joined.
    let found = find(&client, json!({ "query": "@books_dept" }))
        .await
        .unwrap();
    assert_eq!(ids(&found), [fake_issued_id(ACCOUNTING)]);
    assert!(found["chats"][0].get("joined").is_none());
    // A public bot by @username: users are never "not joined".
    let found = find(&client, json!({ "query": "@books_bot" }))
        .await
        .unwrap();
    assert_eq!(ids(&found), [fake_issued_id(PUBLIC_BOT)]);
    assert_eq!(found["chats"][0]["type"], "bot");

    // Read it without joining.
    let info = call_tool(&client, "get_chat_info", json!({ "chat_id": news }))
        .await
        .unwrap();
    assert_eq!(info["title"], "Accounting News");
    let history = call_tool(
        &client,
        "get_messages",
        json!({ "chat_id": news, "limit": 2 }),
    )
    .await
    .unwrap();
    let texts: Vec<&str> = history["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["news 5", "news 4"]);
    // get_media reaches its message: no media there, not "not your chat".
    let media = call_tool(
        &client,
        "get_media",
        json!({ "chat_id": news, "message_id": 5, "mode": "download" }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!media.contains("not one of your chats"), "{media}");
    assert!(media.contains("media"), "{media}");
    // Still not one of the account's chats.
    let listed = call_tool(&client, "list_chats", json!({})).await.unwrap();
    assert!(!listed.to_string().contains("channel:909"));
}

#[tokio::test]
async fn a_message_link_answers_the_chat_and_message_for_around_id() {
    let (_server, client) = client().await;
    let found = find(
        &client,
        json!({ "query": "https://t.me/acc_news/3?single" }),
    )
    .await
    .unwrap();
    let chat = &found["chats"][0];
    assert_eq!(chat["id"], fake_issued_id(PUBLIC));
    assert_eq!(chat["message_id"], 3);
    assert!(chat.get("topic").is_none());
    let around = call_tool(
        &client,
        "get_messages",
        json!({ "chat_id": chat["id"], "around_id": chat["message_id"], "limit": 3 }),
    )
    .await
    .unwrap();
    let target = around["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["target"] == true)
        .unwrap();
    assert_eq!(target["text"], "news 3");

    // A private link into an own supergroup's Topic.
    let found = find(&client, json!({ "query": "t.me/c/303/5/7" }))
        .await
        .unwrap();
    assert_eq!(
        found["chats"][0],
        json!({
            "id": fake_issued_id(ACCOUNTING),
            "title": "Accounting",
            "type": "supergroup",
            "username": "books_dept",
            "message_id": 7,
            "topic": 5,
        })
    );
}

#[tokio::test]
async fn an_invite_link_is_previewed_and_never_joined() {
    let (_server, client) = client().await;
    let found = find(&client, json!({ "query": "https://t.me/+SecretClub" }))
        .await
        .unwrap();
    assert_eq!(
        found,
        json!({
            "chats": [],
            "invite": {
                "title": "Secret Club",
                "type": "supergroup",
                "member_count": 12,
                "joined": false,
                "about": "members only",
            },
        })
    );
    // Already in it: the chat, with its id.
    let found = find(&client, json!({ "query": "t.me/joinchat/Books" }))
        .await
        .unwrap();
    assert_eq!(ids(&found), [fake_issued_id(ACCOUNTING)]);
    assert_eq!(found["invite"]["joined"], true);
    // Readable without joining (a peek): the chat, not joined.
    let found = find(&client, json!({ "query": "t.me/+News" }))
        .await
        .unwrap();
    assert_eq!(ids(&found), [fake_issued_id(PUBLIC)]);
    assert_eq!(found["chats"][0]["joined"], false);
    assert_eq!(found["invite"]["joined"], false);
    // Nothing was joined.
    let listed = call_tool(&client, "list_chats", json!({})).await.unwrap();
    assert!(!listed.to_string().contains("Secret Club"));
    assert!(!listed.to_string().contains("channel:909"));
}

#[tokio::test]
async fn a_resolve_flood_says_how_long_and_leaves_word_search_alone() {
    let mut flooded = data();
    flooded.resolve_flood_wait = Some(7200);
    let (_server, client) = client_for(flooded).await;
    for query in ["t.me/acc_news", "@acc_news", "t.me/+SecretClub"] {
        let message = find(&client, json!({ "query": query }))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("wait 7200 s") && message.contains("@usernames"),
            "{query}: {message}"
        );
    }
    // Words, and an own whole @username, need no resolving.
    assert_eq!(
        ids(&find(&client, json!({ "query": "acc" })).await.unwrap()).len(),
        3
    );
    assert_eq!(
        ids(&find(&client, json!({ "query": "@books_dept" }))
            .await
            .unwrap()),
        [fake_issued_id(ACCOUNTING)]
    );
    // A prefix of an own @username that isn't one: the flood says how long.
    assert!(find(&client, json!({ "query": "@books" })).await.is_err());
    call_tool(&client, "list_chats", json!({})).await.unwrap();
}

#[tokio::test]
async fn public_adds_global_results_after_own_ones_and_marks_strangers() {
    let (_server, client) = client().await;
    let own = find(&client, json!({ "query": "acc" })).await.unwrap();
    let same = find(&client, json!({ "query": "acc", "public": false }))
        .await
        .unwrap();
    assert_eq!(own, same, "default unchanged");

    let found = find(&client, json!({ "query": "acc", "public": true }))
        .await
        .unwrap();
    // Own first (Accounting is in both lists: once), then the public channel.
    assert_eq!(
        ids(&found),
        [
            fake_issued_id(ACCOUNTING),
            "user:106".to_string(),
            fake_issued_id(CAROL),
            fake_issued_id(PUBLIC),
        ]
    );
    assert!(found["chats"][0].get("joined").is_none());
    assert_eq!(
        found["chats"][3],
        json!({
            "id": fake_issued_id(PUBLIC),
            "title": "Accounting News",
            "type": "channel",
            "username": "acc_news",
            "joined": false,
        })
    );
    // A public bot: users are never "not joined".
    let found = find(&client, json!({ "query": "books", "public": true }))
        .await
        .unwrap();
    assert_eq!(
        ids(&found),
        [fake_issued_id(ACCOUNTING), fake_issued_id(PUBLIC_BOT)]
    );
    assert!(found["chats"][1].get("joined").is_none());
    // A whole @username a global result has: found by the search, not resolved
    // (a resolve flood doesn't touch it).
    let mut flooded = data();
    flooded.resolve_flood_wait = Some(7200);
    let (_flooded_server, flooded_client) = client_for(flooded).await;
    let found = find(
        &flooded_client,
        json!({ "query": "@acc_news", "public": true }),
    )
    .await
    .unwrap();
    assert_eq!(ids(&found), [fake_issued_id(PUBLIC)]);
    assert_eq!(found["chats"][0]["joined"], false);
    // Within the limit: own ones first.
    let found = find(
        &client,
        json!({ "query": "acc", "public": true, "limit": 2 }),
    )
    .await
    .unwrap();
    assert_eq!(
        ids(&found),
        [fake_issued_id(ACCOUNTING), "user:106".to_string()]
    );
    // The public channel reads.
    call_tool(
        &client,
        "get_messages",
        json!({ "chat_id": fake_issued_id(PUBLIC), "limit": 1 }),
    )
    .await
    .unwrap();
    // A search flood holds it back like any search.
    let mut flooded = data();
    flooded.search_flood_wait = Some(300);
    let (_server, client) = client_for(flooded).await;
    let message = find(&client, json!({ "query": "acc", "public": true }))
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("wait 300 s"), "{message}");
}
