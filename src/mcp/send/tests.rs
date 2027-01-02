//! The sending tools of the `write` Scope through `/mcp` with rmcp's own
//! client, on the fake Telegram: send_message (#46) sends at once (ADR-0008),
//! never the same text twice within a minute, with save_draft's text and forum
//! rules; react and mark_read (#47) a standard emoji only, a Topic only in a
//! forum. In any Chat a tool can name (ADR-0010).

use std::{net::SocketAddr, sync::Arc};

use axum::{extract::Request, middleware::Next};
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, ClientConfig, ErrorCode},
    service::RunningService,
    transport::{
        StreamableHttpClientTransport,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use serde_json::{Value, json};

use super::TgMcp;
use crate::{
    auth::Caller,
    limits::WriteLimit,
    links::MediaLinks,
    scope::Scopes,
    sessions::{TokenTtl, Vault},
    tg::{
        Account, Connector, FakeConnector, TgError,
        chats::{ChatId, ChatKind, ChatSummary},
        fake::{FIRST_SENT_ID, FakeData, FakeTopic, fake_issued_id},
        mark_read::MarkedRead,
        messages::{MediaKind, RawHistoryMessage},
    },
};

const ME: i64 = 42;
/// With messages 5 and 6 from Alice, and the Account's own 8 (text) and
/// 9 (a photo) from before the server ran.
const ALICE: ChatId = ChatId::User(101);
/// With message 7.
const BOB: ChatId = ChatId::User(102);
/// A forum: General (1) with message 5, Releases (10) with messages 10 and 12;
/// 5 and 10 mention the Account unseen, and 12 has reactions it hasn't seen.
const FORUM: ChatId = ChatId::Channel(505);
/// A channel whose admins allow only 👍, where the Account may not pin.
const STRICT: ChatId = ChatId::Channel(506);
/// A group with reactions off.
const QUIET: ChatId = ChatId::Chat(507);

fn raw(id: i32, topic: Option<i32>) -> RawHistoryMessage {
    RawHistoryMessage {
        comments: None,
        post_author: None,
        id,
        date: 1_793_923_200 + id,
        from: None,
        out: false,
        text: "earlier".into(),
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
    let chat = |id: ChatId, kind| ChatSummary {
        id: id.to_string(),
        title: "a chat".into(),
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
    };
    FakeData::new(Account {
        id: ME,
        first_name: "Me".into(),
        last_name: None,
        username: None,
    })
    .with_chats(vec![
        chat(ALICE, ChatKind::Private),
        chat(BOB, ChatKind::Private),
        chat(FORUM, ChatKind::Supergroup),
        chat(STRICT, ChatKind::Channel),
        chat(QUIET, ChatKind::Group),
    ])
    .with_messages(
        ALICE,
        vec![
            raw(5, None),
            raw(6, None),
            RawHistoryMessage {
                out: true,
                ..raw(8, None)
            },
            RawHistoryMessage {
                out: true,
                media: Some(MediaKind::Photo.into()),
                ..raw(9, None)
            },
        ],
    )
    .with_messages(BOB, vec![raw(7, None)])
    .with_messages(
        FORUM,
        vec![raw(5, None), raw(10, Some(10)), raw(12, Some(10))],
    )
    .with_topics(
        FORUM,
        vec![FakeTopic::new(10, "Releases"), FakeTopic::new(1, "General")],
    )
    .with_messages(STRICT, vec![raw(3, None)])
    .with_messages(QUIET, vec![raw(4, None)])
    .with_allowed_reactions(STRICT, &["👍"])
    .with_allowed_reactions(QUIET, &[])
    .with_no_pin_rights(STRICT)
    .with_unread_mentions(FORUM, &[5, 10])
    .with_unread_reactions(FORUM, &[12])
}

type Client = RunningService<RoleClient, ClientConfig>;

/// `/mcp` for one Grant with `scopes`.
struct Server {
    client: Client,
    connector: FakeConnector,
    links: Arc<MediaLinks>,
    _stop: tokio_util::sync::DropGuard,
    _dir: tempfile::TempDir,
}

async fn server(scopes: Scopes) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open_path(&dir.path().join("t.db"), TokenTtl::default())
        .await
        .unwrap();
    let issued = vault
        .create_grant_with_scopes("client", ME, &serde_json::to_vec(&data()).unwrap(), scopes)
        .await
        .unwrap();
    let grant = vault.open(issued.access.expose()).await.unwrap();
    let connector = FakeConnector::default();
    let caller = Caller {
        grant_id: grant.grant_id.clone(),
        account_id: grant.account_id,
        scopes,
        telegram: connector.connect(grant).await.unwrap(),
        session_key: None,
    };

    let links = Arc::new(MediaLinks::new("http://127.0.0.1"));
    let served = links.clone();
    let sent_log = Arc::new(vault);
    let stop = tokio_util::sync::CancellationToken::new();
    let mcp = StreamableHttpService::new(
        move || {
            Ok(TgMcp::with_tools(links.clone(), TgMcp::scoped_tools())
                .with_sent_log(sent_log.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_allowed_hosts(["127.0.0.1"])
            .with_cancellation_token(stop.clone()),
    );
    let app = axum::Router::new()
        .nest_service("/mcp", mcp)
        .layer(axum::middleware::from_fn(
            move |mut request: Request, next: Next| {
                request.extensions_mut().insert(caller.clone());
                next.run(request)
            },
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let serving = stop.clone();
    tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(serving.cancelled_owned())
            .await
            .unwrap();
    });
    crate::serverless::install_crypto_provider();
    let transport = StreamableHttpClientTransport::from_uri(format!("http://{addr}/mcp"));
    let client = ClientConfig::default()
        .serve(transport)
        .await
        .expect("initialize");
    Server {
        client,
        connector,
        links: served,
        _stop: stop.drop_guard(),
        _dir: dir,
    }
}

async fn sending() -> Server {
    server(Scopes::READ_WRITE).await
}

/// `tool` with `arguments`: its structured result, or the error's code and
/// message.
async fn call(
    server: &Server,
    tool: &'static str,
    arguments: Value,
) -> Result<Value, (i32, String)> {
    match server
        .client
        .call_tool(
            CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
    {
        // What rmcp says of arguments it can't read.
        Ok(result) if result.is_error == Some(true) => Err((0, format!("{:?}", result.content))),
        Ok(result) => Ok(result.structured_content.expect("structured output")),
        Err(rmcp::ServiceError::McpError(err)) => Err((err.code.0, err.message.to_string())),
        Err(other) => panic!("{other}"),
    }
}

async fn react(
    server: &Server,
    chat: ChatId,
    message_id: i32,
    emoji: Option<&str>,
) -> Result<Value, (i32, String)> {
    call(
        server,
        "react",
        json!({ "chat_id": fake_issued_id(chat), "message_id": message_id, "emoji": emoji }),
    )
    .await
}

async fn mark_read(server: &Server, chat: ChatId, extra: Value) -> Result<Value, (i32, String)> {
    let mut arguments = json!({ "chat_id": fake_issued_id(chat) });
    arguments
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    call(server, "mark_read", arguments).await
}

fn invalid_params(result: Result<Value, (i32, String)>) -> String {
    match result {
        Err((code, msg)) => {
            assert_eq!(code, ErrorCode::INVALID_PARAMS.0, "{msg}");
            msg
        }
        Ok(value) => panic!("expected invalid params, got {value}"),
    }
}

async fn send_message(server: &Server, arguments: Value) -> Result<Value, (i32, String)> {
    call(server, "send_message", arguments).await
}

async fn send_text(server: &Server, chat: ChatId, text: &str) -> Result<Value, (i32, String)> {
    send_message(
        server,
        json!({ "chat_id": fake_issued_id(chat), "text": text }),
    )
    .await
}

/// The error's message, whatever kind of error it is.
fn refused(result: Result<Value, (i32, String)>) -> String {
    match result {
        Err((_, msg)) => msg,
        Ok(value) => panic!("expected an error, got {value}"),
    }
}

#[tokio::test]
async fn a_message_is_sent_at_once_to_any_chat_it_can_name() {
    let server = sending().await;
    let sent = send_text(&server, ALICE, "**hi** Alice").await.unwrap();
    assert_eq!(sent["status"], "sent", "{sent}");
    assert_eq!(sent["message_id"], FIRST_SENT_ID);
    assert_eq!(sent["chat_id"], fake_issued_id(ALICE));
    assert!(sent["date"].as_str().unwrap().ends_with('Z'), "{sent}");
    for gone in ["confirm_url", "expires_at"] {
        assert!(sent.get(gone).is_none(), "{gone}: {sent}");
    }
    let messages = server.connector.sent().of(ME);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].chat, ALICE);
    assert_eq!(messages[0].text.text, "hi Alice");
    assert_eq!(messages[0].text.entities.len(), 1, "the bold");

    // Any chat it can name: no list of ours.
    let sent = send_text(&server, BOB, "hi Bob").await.unwrap();
    assert_eq!(sent["status"], "sent", "{sent}");
    let messages = server.connector.sent().of(ME);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].chat, BOB);
}

#[tokio::test]
async fn the_same_text_to_the_same_chat_within_a_minute_is_already_sent() {
    let server = sending().await;
    let first = send_text(&server, ALICE, "see you").await.unwrap();
    assert_eq!(first["status"], "sent");
    let msg = refused(send_text(&server, ALICE, "see you").await);
    assert!(
        msg.contains(&format!("already sent: message {FIRST_SENT_ID}")),
        "{msg}"
    );
    // The same as the chat shows it: Markdown that formats nothing is plain.
    let plain = json!({ "chat_id": fake_issued_id(ALICE), "text": "see you", "format": "plain" });
    assert!(refused(send_message(&server, plain).await).contains("already sent"));

    // Another chat, or another text, is another message.
    let in_general = json!({ "chat_id": fake_issued_id(FORUM), "text": "see you", "topic": 1 });
    assert_eq!(
        send_message(&server, in_general).await.unwrap()["status"],
        "sent"
    );
    assert_eq!(
        send_text(&server, ALICE, "see you!").await.unwrap()["status"],
        "sent"
    );
    assert_eq!(server.connector.sent().of(ME).len(), 3);
}

#[tokio::test]
async fn a_refused_send_says_when_to_retry_and_holds_nothing_back() {
    let server = sending().await;
    for (refusal, says) in [
        (
            TgError::WritesLimited {
                seconds: 42,
                limit: WriteLimit::Chat,
            },
            "Too many messages to this chat right now; retry in 42 s",
        ),
        (
            TgError::SlowMode { seconds: 17 },
            "slow mode: each member may send one message per set interval; retry in 17 s",
        ),
        (TgError::PeerFlood, "PEER_FLOOD"),
    ] {
        server.connector.sent().refuse_next(refusal);
        let msg = refused(send_text(&server, ALICE, "once more").await);
        assert!(msg.contains(says), "{says}: {msg}");
        assert!(server.connector.sent().of(ME).is_empty());
    }
    // Nothing was sent, so nothing is a duplicate.
    assert_eq!(
        send_text(&server, ALICE, "once more").await.unwrap()["status"],
        "sent"
    );
}

#[tokio::test]
async fn text_and_forum_rules_are_save_drafts() {
    let server = sending().await;
    let forum = fake_issued_id(FORUM);
    let alice = fake_issued_id(ALICE);

    let msg = refused(send_message(&server, json!({ "chat_id": forum, "text": "a" })).await);
    assert!(
        msg.contains("is a forum") && msg.contains("General is 1"),
        "{msg}"
    );
    let msg = refused(
        send_message(
            &server,
            json!({ "chat_id": alice, "text": "b", "topic": 1 }),
        )
        .await,
    );
    assert!(msg.contains("not a forum"), "{msg}");
    let msg = refused(
        send_message(
            &server,
            json!({ "chat_id": forum, "text": "c", "reply_to": 12, "topic": 1 }),
        )
        .await,
    );
    assert!(msg.contains("in Topic 10, not in topic 1"), "{msg}");
    let msg = refused(
        send_message(
            &server,
            json!({ "chat_id": alice, "text": "d", "reply_to": 0 }),
        )
        .await,
    );
    assert!(msg.contains("reply_to must be a positive id"), "{msg}");
    let msg = refused(
        send_message(
            &server,
            json!({ "chat_id": alice, "text": "x".repeat(4097) }),
        )
        .await,
    );
    assert!(msg.contains("4097") && msg.contains("not split"), "{msg}");
    for blank in ["", "  \n"] {
        let msg = refused(send_message(&server, json!({ "chat_id": alice, "text": blank })).await);
        assert!(msg.contains("a message needs some text"), "{msg}");
    }
    assert!(server.connector.sent().of(ME).is_empty());

    // In a Topic, a reply that finds its Topic, and plain text as given.
    let in_topic = send_message(
        &server,
        json!({ "chat_id": forum, "text": "e", "topic": 10 }),
    )
    .await
    .unwrap();
    assert_eq!(
        (in_topic["status"].as_str(), in_topic["topic"].as_i64()),
        (Some("sent"), Some(10))
    );
    let reply = send_message(
        &server,
        json!({ "chat_id": forum, "text": "f", "reply_to": 12 }),
    )
    .await
    .unwrap();
    assert_eq!(reply["topic"], 10, "{reply}");
    assert_eq!(reply["reply_to"], 12, "{reply}");
    let plain = send_message(
        &server,
        json!({ "chat_id": alice, "text": "**as is**", "format": "plain" }),
    )
    .await
    .unwrap();
    assert_eq!(plain["status"], "sent");
    let sent = server.connector.sent().of(ME);
    assert_eq!(sent.len(), 3);
    assert_eq!((sent[0].topic, sent[0].reply_to), (Some(10), None));
    assert_eq!((sent[1].topic, sent[1].reply_to), (Some(10), Some(12)));
    assert_eq!(sent[2].text.text, "**as is**");
    assert!(sent[2].text.entities.is_empty());
}

#[tokio::test]
async fn send_message_is_listed_as_a_bounded_destructive_open_world_write() {
    let server = sending().await;
    let tools = server.client.list_all_tools().await.unwrap();
    let tool = tools
        .iter()
        .find(|t| t.name == "send_message")
        .expect("listed for a send Grant");
    let hints = tool.annotations.as_ref().unwrap();
    assert_eq!(hints.read_only_hint, Some(false));
    assert_eq!(hints.idempotent_hint, Some(false));
    // So that clients ask the user by default (ADR-0008); nothing here
    // relies on it.
    assert_eq!(hints.destructive_hint, Some(true), "it can't be unsent");
    assert_eq!(hints.open_world_hint, Some(true), "others read it");
    let description = tool.description.as_deref().unwrap();
    for words in [
        "Send a message as the user",
        "sent at once",
        "already sent: message N",
        "never retry it on your own",
    ] {
        assert!(description.contains(words), "{words}: {description}");
    }
    for gone in ["confirm", "pending", "Draft"] {
        assert!(!description.contains(gone), "{gone}: {description}");
    }
    let input = serde_json::to_value(tool.input_schema.as_ref()).unwrap();
    assert_eq!(input["properties"]["text"]["maxLength"], 16_384);
    assert_eq!(input["properties"]["text"]["minLength"], 1);
    assert!(input["properties"]["chat_id"]["maxLength"].is_u64());
    assert_eq!(input["required"], json!(["chat_id", "text"]));
    let output = serde_json::to_value(tool.output_schema.as_ref().unwrap().as_ref()).unwrap();
    let statuses: Vec<&Value> = output["$defs"]["SendStatus"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|status| &status["const"])
        .collect();
    assert_eq!(statuses, [&json!("sent")], "{output}");
    assert_eq!(
        output["required"],
        json!(["status", "chat_id", "message_id", "date"]),
        "{output}"
    );
    assert!(
        output["properties"].get("confirm_url").is_none(),
        "{output}"
    );
}

#[tokio::test]
async fn a_reaction_is_set_replaced_and_removed_without_confirmation() {
    let server = sending().await;
    let reactions = server.connector.reactions();

    let set = react(&server, ALICE, 5, Some("👍")).await.unwrap();
    assert_eq!(
        set,
        json!({
            "status": "set",
            "chat_id": fake_issued_id(ALICE),
            "message_id": 5,
            "emoji": "👍"
        })
    );
    assert_eq!(reactions.on(ME, ALICE, 5).as_deref(), Some("👍"));

    // Replaced; Telegram's own spelling of ❤️ comes back.
    let replaced = react(&server, ALICE, 5, Some("❤️")).await.unwrap();
    assert_eq!(replaced["emoji"], "❤");
    assert_eq!(reactions.on(ME, ALICE, 5).as_deref(), Some("❤"));
    // The same again is no error.
    assert_eq!(react(&server, ALICE, 5, Some("❤")).await.unwrap(), replaced);
    // Another message keeps its own.
    assert_eq!(reactions.on(ME, ALICE, 6), None);

    let removed = react(&server, ALICE, 5, None).await.unwrap();
    assert_eq!(
        removed,
        json!({ "status": "removed", "chat_id": fake_issued_id(ALICE), "message_id": 5 })
    );
    assert_eq!(reactions.on(ME, ALICE, 5), None);
    assert_eq!(react(&server, ALICE, 5, None).await.unwrap(), removed);
    assert_eq!(reactions.calls(ME), 5);
}

#[tokio::test]
async fn custom_emoji_and_paid_reactions_are_invalid_params_and_never_reach_telegram() {
    let server = sending().await;
    for custom in ["custom", "5368324170671202286"] {
        let msg = invalid_params(react(&server, ALICE, 5, Some(custom)).await);
        assert!(
            msg.contains("custom emoji reactions are not supported"),
            "{msg}"
        );
    }
    let msg = invalid_params(react(&server, ALICE, 5, Some("paid")).await);
    assert!(msg.contains("paid reactions"), "{msg}");
    let msg = invalid_params(react(&server, ALICE, 5, Some("🦖")).await);
    assert!(
        msg.contains("not one of Telegram's standard reactions"),
        "{msg}"
    );
    assert!(msg.contains("👍 👎 ❤"), "{msg}");
    assert_eq!(server.connector.reactions().calls(ME), 0);
}

#[tokio::test]
async fn emoji_must_be_given_null_to_remove() {
    let server = sending().await;
    let missing = call(
        &server,
        "react",
        json!({ "chat_id": fake_issued_id(ALICE), "message_id": 5 }),
    )
    .await;
    let Err((_, msg)) = missing else {
        panic!("a missing emoji removes nothing: {missing:?}")
    };
    assert!(msg.contains("missing field `emoji`"), "{msg}");
    assert_eq!(server.connector.reactions().calls(ME), 0);
}

#[tokio::test]
async fn a_chat_that_restricts_reactions_refuses_the_others_clearly() {
    let server = sending().await;
    let msg = invalid_params(react(&server, STRICT, 3, Some("❤")).await);
    assert!(
        msg.contains("channel:506 doesn't allow the reaction ❤ (REACTION_INVALID)"),
        "{msg}"
    );
    react(&server, STRICT, 3, Some("👍")).await.unwrap();

    let msg = invalid_params(react(&server, QUIET, 4, Some("👍")).await);
    assert!(msg.contains("turned reactions off there"), "{msg}");

    let msg = invalid_params(react(&server, ALICE, 99, Some("👍")).await);
    assert!(
        msg.contains("message 99 is not a message of user:101"),
        "{msg}"
    );
}

#[tokio::test]
async fn a_chat_is_marked_read_up_to_its_latest_message_or_up_to() {
    let server = sending().await;
    let latest = mark_read(&server, ALICE, json!({})).await.unwrap();
    assert_eq!(latest, json!({ "chat_id": fake_issued_id(ALICE) }));
    let up_to = mark_read(&server, ALICE, json!({ "up_to": 5 }))
        .await
        .unwrap();
    assert_eq!(
        up_to,
        json!({ "chat_id": fake_issued_id(ALICE), "up_to": 5 })
    );
    // Again: no error.
    mark_read(&server, ALICE, json!({ "up_to": 5 }))
        .await
        .unwrap();
    assert_eq!(
        server.connector.reads().of(ME),
        [
            MarkedRead {
                chat: ALICE,
                topic: None,
                up_to: None,
                mentions: false,
                reactions: false,
            },
            MarkedRead {
                chat: ALICE,
                topic: None,
                up_to: Some(5),
                mentions: false,
                reactions: false,
            },
            MarkedRead {
                chat: ALICE,
                topic: None,
                up_to: Some(5),
                mentions: false,
                reactions: false,
            },
        ]
    );
}

#[tokio::test]
async fn in_a_forum_only_the_topic_is_marked_read() {
    let server = sending().await;
    let topic = mark_read(&server, FORUM, json!({ "topic": 10 }))
        .await
        .unwrap();
    assert_eq!(
        topic,
        json!({ "chat_id": fake_issued_id(FORUM), "topic": 10, "up_to": 12 }),
        "up to the Topic's latest message"
    );
    let general = mark_read(&server, FORUM, json!({ "topic": 1, "up_to": 5 }))
        .await
        .unwrap();
    assert_eq!(general["up_to"], 5);
    assert_eq!(general["topic"], 1);

    let msg = invalid_params(mark_read(&server, FORUM, json!({ "topic": 99 })).await);
    assert!(
        msg.contains("topic 99 is not a Topic of this forum"),
        "{msg}"
    );
    let msg = invalid_params(mark_read(&server, ALICE, json!({ "topic": 1 })).await);
    assert!(msg.contains("is not a forum"), "{msg}");
    assert_eq!(server.connector.reads().of(ME).len(), 2);
}

#[tokio::test]
async fn any_chat_it_can_name_takes_a_reaction_and_a_read_mark() {
    let server = sending().await;
    let reacted = react(&server, BOB, 7, Some("👍")).await.unwrap();
    assert_eq!(reacted["status"], "set", "{reacted}");
    mark_read(&server, BOB, json!({})).await.unwrap();
    assert_eq!(server.connector.reactions().calls(ME), 1);
    assert_eq!(server.connector.reads().of(ME).len(), 1);
}

#[tokio::test]
async fn without_write_neither_is_listed_nor_callable() {
    for scopes in [Scopes::READ_ONLY, Scopes::from_stored("read send organize")] {
        let server = server(scopes).await;
        let tools = server.client.list_all_tools().await.unwrap();
        assert!(tools.iter().any(|t| t.name == "get_drafts"));
        assert!(
            !tools
                .iter()
                .any(|t| t.name == "react" || t.name == "mark_read" || t.name == "save_draft")
        );
        let msg = invalid_params(react(&server, ALICE, 5, Some("👍")).await);
        assert!(msg.contains("react needs the `write` Scope"), "{msg}");
        let msg = invalid_params(mark_read(&server, ALICE, json!({})).await);
        assert!(msg.contains("mark_read needs the `write` Scope"), "{msg}");
        assert_eq!(server.connector.reactions().calls(ME), 0);
        assert!(server.connector.reads().of(ME).is_empty());
    }
}

#[tokio::test]
async fn both_are_listed_as_bounded_idempotent_writes_others_see() {
    let server = sending().await;
    let tools = server.client.list_all_tools().await.unwrap();
    for name in ["react", "mark_read"] {
        let tool = tools.iter().find(|t| t.name == name).expect(name);
        let hints = tool.annotations.as_ref().unwrap();
        assert_eq!(hints.read_only_hint, Some(false), "{name}");
        assert_eq!(hints.destructive_hint, Some(false), "{name}");
        assert_eq!(hints.idempotent_hint, Some(true), "{name}");
        assert_eq!(hints.open_world_hint, Some(true), "{name}");
        assert!(tool.output_schema.is_some(), "{name}");
    }
    let react = tools.iter().find(|t| t.name == "react").unwrap();
    let input = serde_json::to_value(&*react.input_schema).unwrap();
    let required: Vec<&str> = input["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(required.contains(&"emoji"), "{input}");
    let emoji = &input["properties"]["emoji"];
    assert_eq!(emoji["type"], json!(["string", "null"]), "{input}");
    assert_eq!(emoji["maxLength"], 16, "{input}");
    assert!(
        emoji["description"]
            .as_str()
            .unwrap()
            .contains("null removes")
    );
    assert_eq!(
        input["properties"]["chat_id"]["maxLength"],
        crate::tg::chats::CHAT_REF_MAX_LEN,
        "{input}"
    );
}

async fn edit(
    server: &Server,
    chat: ChatId,
    message_id: i32,
    text: &str,
) -> Result<Value, (i32, String)> {
    call(
        server,
        "edit_message",
        json!({ "chat_id": fake_issued_id(chat), "message_id": message_id, "text": text }),
    )
    .await
}

async fn pin(
    server: &Server,
    chat: ChatId,
    message_id: i32,
    extra: Value,
) -> Result<Value, (i32, String)> {
    let mut arguments = json!({ "chat_id": fake_issued_id(chat), "message_id": message_id });
    arguments
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    call(server, "pin_message", arguments).await
}

/// The refusal says nothing changed.
fn unchanged(result: Result<Value, (i32, String)>, says: &str) {
    let msg = invalid_params(result);
    assert!(msg.contains(says), "{msg}");
    assert!(msg.contains("nothing was changed"), "{msg}");
}

#[tokio::test]
async fn an_own_message_is_edited_formatted_and_the_same_text_is_a_no_op() {
    let server = sending().await;
    send_text(&server, ALICE, "first").await.unwrap();
    let edited = edit(&server, ALICE, FIRST_SENT_ID, "**second**")
        .await
        .unwrap();
    assert_eq!(
        edited,
        json!({
            "status": "edited",
            "chat_id": fake_issued_id(ALICE),
            "message_id": FIRST_SENT_ID,
        })
    );
    let held = server.connector.sent().of(ME);
    assert_eq!(held.len(), 1, "an edit is no new message");
    assert_eq!(held[0].text.text, "second");
    assert_eq!(
        held[0].text.entities.len(),
        1,
        "bold, as send_message formats it"
    );
    assert!(held[0].edited);

    let again = edit(&server, ALICE, FIRST_SENT_ID, "**second**")
        .await
        .unwrap();
    assert_eq!(again["status"], "unchanged", "{again}");

    // The same limit as send_message, checked before Telegram.
    let msg = invalid_params(edit(&server, ALICE, FIRST_SENT_ID, &"x".repeat(4097)).await);
    assert!(msg.contains("Telegram takes at most 4096"), "{msg}");
    assert_eq!(server.connector.sent().of(ME)[0].text.text, "second");
}

#[tokio::test]
async fn an_edit_telegram_refuses_says_what_happened_and_that_nothing_changed() {
    let server = sending().await;
    unchanged(
        edit(&server, ALICE, 5, "mine now").await,
        "was not sent by this account",
    );
    unchanged(edit(&server, ALICE, 8, "too late").await, "too old to edit");
    unchanged(edit(&server, ALICE, 9, "a caption").await, "carries media");
    unchanged(
        edit(&server, ALICE, 99, "nowhere").await,
        "message 99 is not a message of user:101",
    );
    assert!(server.connector.sent().of(ME).is_empty());
}

#[tokio::test]
async fn a_pin_is_silent_unless_asked_and_unpins_again() {
    let server = sending().await;
    let pinned = pin(&server, ALICE, 5, json!({})).await.unwrap();
    assert_eq!(
        pinned,
        json!({
            "status": "pinned",
            "chat_id": fake_issued_id(ALICE),
            "message_id": 5,
            "notified": false,
        })
    );
    assert_eq!(server.connector.pins().on(ME, ALICE, 5), Some(false));
    let loud = pin(&server, ALICE, 6, json!({ "notify": true }))
        .await
        .unwrap();
    assert_eq!(loud["notified"], true, "{loud}");
    assert_eq!(server.connector.pins().on(ME, ALICE, 6), Some(true));

    let unpinned = pin(&server, ALICE, 5, json!({ "unpin": true }))
        .await
        .unwrap();
    assert_eq!(
        unpinned,
        json!({ "status": "unpinned", "chat_id": fake_issued_id(ALICE), "message_id": 5 })
    );
    assert_eq!(server.connector.pins().on(ME, ALICE, 5), None);
    // Again: no error.
    pin(&server, ALICE, 5, json!({ "unpin": true }))
        .await
        .unwrap();

    // A message sent at run time is pinned like any other.
    send_text(&server, ALICE, "pin me").await.unwrap();
    pin(&server, ALICE, FIRST_SENT_ID, json!({})).await.unwrap();
    assert_eq!(server.connector.pins().calls(ME), 5);
}

#[tokio::test]
async fn a_pin_telegram_refuses_says_what_happened_and_that_nothing_changed() {
    let server = sending().await;
    unchanged(
        pin(&server, STRICT, 3, json!({})).await,
        "no right to pin messages in channel:506",
    );
    unchanged(
        pin(&server, ALICE, 99, json!({})).await,
        "message 99 is not a message of user:101",
    );
    assert_eq!(server.connector.pins().calls(ME), 0);
}

/// FORUM's counts in list_chats.
async fn forum_counts(server: &Server) -> (Value, Value) {
    let page = call(server, "list_chats", json!({ "limit": 100 }))
        .await
        .unwrap();
    let forum = page["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(fake_issued_id(FORUM)))
        .cloned()
        .unwrap();
    (
        forum.get("unread_mentions").cloned().unwrap_or(json!(0)),
        forum.get("unread_reactions").cloned().unwrap_or(json!(0)),
    )
}

#[tokio::test]
async fn mark_read_clears_mentions_and_reactions_in_the_topic_or_the_chat() {
    let server = sending().await;
    assert_eq!(forum_counts(&server).await, (json!(2), json!(1)));

    // Only the Releases Topic's mention (10); General's (5) stays.
    let topic = mark_read(&server, FORUM, json!({ "topic": 10, "mentions": true }))
        .await
        .unwrap();
    assert_eq!(
        topic,
        json!({
            "chat_id": fake_issued_id(FORUM),
            "topic": 10,
            "up_to": 12,
            "mentions": true,
        })
    );
    assert_eq!(forum_counts(&server).await, (json!(1), json!(1)));

    let all = mark_read(
        &server,
        FORUM,
        json!({ "mentions": true, "reactions": true }),
    )
    .await
    .unwrap();
    assert_eq!(
        all,
        json!({ "chat_id": fake_issued_id(FORUM), "mentions": true, "reactions": true })
    );
    assert_eq!(forum_counts(&server).await, (json!(0), json!(0)));
    let unread = call(
        &server,
        "get_messages",
        json!({ "chat_id": fake_issued_id(FORUM), "unread": "mentions" }),
    )
    .await
    .unwrap();
    assert_eq!(unread["messages"], json!([]), "{unread}");
}

#[tokio::test]
async fn edit_and_pin_need_write_and_are_bounded_undoable_writes() {
    for scopes in [Scopes::READ_ONLY, Scopes::from_stored("read draft send")] {
        let server = server(scopes).await;
        let tools = server.client.list_all_tools().await.unwrap();
        assert!(
            !tools
                .iter()
                .any(|t| t.name == "edit_message" || t.name == "pin_message")
        );
        let msg = invalid_params(edit(&server, ALICE, 8, "x").await);
        assert!(
            msg.contains("edit_message needs the `write` Scope"),
            "{msg}"
        );
        let msg = invalid_params(pin(&server, ALICE, 5, json!({})).await);
        assert!(msg.contains("pin_message needs the `write` Scope"), "{msg}");
        assert_eq!(server.connector.pins().calls(ME), 0);
    }

    let server = sending().await;
    let tools = server.client.list_all_tools().await.unwrap();
    for name in ["edit_message", "pin_message"] {
        let tool = tools.iter().find(|t| t.name == name).expect(name);
        let hints = tool.annotations.as_ref().unwrap();
        assert_eq!(hints.read_only_hint, Some(false), "{name}");
        assert_eq!(hints.destructive_hint, Some(false), "{name}");
        assert_eq!(hints.open_world_hint, Some(true), "{name}");
        assert!(tool.output_schema.is_some(), "{name}");
        let input = serde_json::to_value(&*tool.input_schema).unwrap();
        assert_eq!(
            input["properties"]["chat_id"]["maxLength"],
            crate::tg::chats::CHAT_REF_MAX_LEN,
            "{input}"
        );
    }
    let edit = tools.iter().find(|t| t.name == "edit_message").unwrap();
    let input = serde_json::to_value(&*edit.input_schema).unwrap();
    assert_eq!(
        input["properties"]["text"]["maxLength"],
        crate::tg::compose::MAX_INPUT_CHARS,
        "{input}"
    );
}

async fn delete(server: &Server, chat: ChatId, ids: &[i32]) -> Result<Value, (i32, String)> {
    call(
        server,
        "delete_messages",
        json!({ "chat_id": fake_issued_id(chat), "message_ids": ids }),
    )
    .await
}

#[tokio::test]
async fn what_send_message_sent_is_deleted_for_everyone() {
    let server = sending().await;
    send_text(&server, ALICE, "one").await.unwrap();
    send_text(&server, ALICE, "two").await.unwrap();
    let second = FIRST_SENT_ID + 1;
    let deleted = delete(&server, ALICE, &[second, FIRST_SENT_ID, second])
        .await
        .unwrap();
    assert_eq!(
        deleted,
        json!({
            "chat_id": fake_issued_id(ALICE),
            "message_ids": [FIRST_SENT_ID, second],
            "deleted": 2,
        })
    );
    assert!(server.connector.sent().of(ME).is_empty());
    let again = refused(delete(&server, ALICE, &[FIRST_SENT_ID]).await);
    assert!(
        again.contains("not such messages"),
        "deleted ones are forgotten: {again}"
    );
}

#[tokio::test]
async fn only_messages_the_server_sent_are_deleted_and_then_all_or_nothing() {
    let server = sending().await;
    send_text(&server, ALICE, "mine").await.unwrap();
    // Alice's 5, and the Account's own 8 written by hand before the server ran.
    for ids in [&[5][..], &[8], &[FIRST_SENT_ID, 5]] {
        let msg = invalid_params(delete(&server, ALICE, ids).await);
        assert!(
            msg.contains("only messages sent through this server in the last 48 hours"),
            "{msg}"
        );
        assert!(msg.contains("nothing was deleted"), "{msg}");
    }
    assert_eq!(
        server.connector.sent().of(ME).len(),
        1,
        "nothing of the call deleted"
    );
    // The same id in another chat is another message.
    let msg = invalid_params(delete(&server, BOB, &[FIRST_SENT_ID]).await);
    assert!(msg.contains("of user:102"), "{msg}");
    for bad in [json!([]), json!([0]), json!((1..=11).collect::<Vec<i32>>())] {
        let result = call(
            &server,
            "delete_messages",
            json!({ "chat_id": fake_issued_id(ALICE), "message_ids": bad }),
        )
        .await;
        assert!(result.is_err(), "{bad}");
    }
    assert_eq!(server.connector.sent().of(ME).len(), 1);
}

async fn send_poll(server: &Server, chat: ChatId, extra: Value) -> Result<Value, (i32, String)> {
    let mut arguments = json!({
        "chat_id": fake_issued_id(chat),
        "question": "Lunch?",
        "options": ["Here", "There"],
    });
    arguments
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    call(server, "send_poll", arguments).await
}

async fn vote(
    server: &Server,
    chat: ChatId,
    message_id: i32,
    options: &[usize],
) -> Result<Value, (i32, String)> {
    call(
        server,
        "vote",
        json!({ "chat_id": fake_issued_id(chat), "message_id": message_id, "options": options }),
    )
    .await
}

/// The Account's vote in its poll `id`, as the fake Telegram holds it.
fn own_vote(server: &Server, id: i32) -> Vec<usize> {
    server
        .connector
        .sent()
        .of(ME)
        .into_iter()
        .find(|m| m.id == id)
        .and_then(|m| m.poll)
        .expect("a sent poll")
        .vote
}

#[tokio::test]
async fn a_poll_is_sent_once_like_a_message_then_voted_in_and_retracted() {
    let server = sending().await;
    let sent = send_poll(&server, ALICE, json!({ "multiple": true }))
        .await
        .unwrap();
    assert_eq!(sent["status"], "sent");
    assert_eq!(sent["message_id"], FIRST_SENT_ID);
    assert_eq!(sent["chat_id"], fake_issued_id(ALICE));
    let held = server.connector.sent().of(ME);
    let poll = held[0].poll.clone().expect("a poll");
    assert_eq!(poll.question, "Lunch?");
    assert_eq!(poll.options, ["Here", "There"]);
    assert!(poll.multiple && poll.anonymous && !poll.quiz);
    assert!(held[0].text.text.is_empty());

    let again = invalid_params(send_poll(&server, ALICE, json!({})).await);
    assert!(again.contains("already sent"), "{again}");
    assert_eq!(server.connector.sent().of(ME).len(), 1);
    // Another question is another poll.
    send_poll(
        &server,
        ALICE,
        json!({ "question": "Dinner?", "anonymous": false }),
    )
    .await
    .unwrap();
    assert!(
        !server.connector.sent().of(ME)[1]
            .poll
            .as_ref()
            .unwrap()
            .anonymous
    );

    let voted = vote(&server, ALICE, FIRST_SENT_ID, &[1, 0, 1])
        .await
        .unwrap();
    assert_eq!(
        voted,
        json!({
            "status": "voted",
            "chat_id": fake_issued_id(ALICE),
            "message_id": FIRST_SENT_ID,
            "options": [0, 1],
        })
    );
    assert_eq!(own_vote(&server, FIRST_SENT_ID), [0, 1]);
    let retracted = vote(&server, ALICE, FIRST_SENT_ID, &[]).await.unwrap();
    assert_eq!(retracted["status"], "retracted");
    assert!(own_vote(&server, FIRST_SENT_ID).is_empty());

    // What the server sent, it may delete: a poll too.
    let deleted = delete(&server, ALICE, &[FIRST_SENT_ID]).await.unwrap();
    assert_eq!(deleted["deleted"], 1);
}

#[tokio::test]
async fn a_vote_the_poll_cant_take_says_so_and_changes_nothing() {
    let server = sending().await;
    send_poll(&server, ALICE, json!({})).await.unwrap();
    vote(&server, ALICE, FIRST_SENT_ID, &[0]).await.unwrap();
    let refused_with = |result: Result<Value, (i32, String)>, says: &str| {
        let msg = refused(result);
        assert!(msg.contains(says), "{msg}");
        assert!(msg.contains("nothing was voted"), "{msg}");
    };
    refused_with(
        vote(&server, ALICE, FIRST_SENT_ID, &[0, 1]).await,
        "takes one option, not 2",
    );
    refused_with(
        vote(&server, ALICE, FIRST_SENT_ID, &[2]).await,
        "has options 0 to 1, not 2",
    );
    // Alice's message 5 is text.
    refused_with(vote(&server, ALICE, 5, &[0]).await, "is not a poll");
    let sent = server.connector.sent();
    sent.set_poll(ME, ALICE, FIRST_SENT_ID, true, false);
    refused_with(vote(&server, ALICE, FIRST_SENT_ID, &[1]).await, "is a quiz");
    refused_with(vote(&server, ALICE, FIRST_SENT_ID, &[]).await, "is a quiz");
    sent.set_poll(ME, ALICE, FIRST_SENT_ID, false, true);
    refused_with(vote(&server, ALICE, FIRST_SENT_ID, &[1]).await, "is closed");
    assert_eq!(own_vote(&server, FIRST_SENT_ID), [0], "the vote as it was");
    let out_of_range = call(
        &server,
        "vote",
        json!({ "chat_id": fake_issued_id(ALICE), "message_id": FIRST_SENT_ID, "options": [12] }),
    )
    .await;
    assert!(out_of_range.is_err());
}

#[tokio::test]
async fn a_poll_telegram_would_refuse_never_reaches_it() {
    let server = sending().await;
    for (bad, says) in [
        (json!({ "question": " " }), "`question` is empty"),
        (json!({ "options": ["only"] }), ""),
        (
            json!({ "options": ["a", "b", " a "] }),
            "options 0 and 2 are the same",
        ),
        (json!({ "options": ["a", ""] }), ""),
        (
            json!({ "options": (0..11).map(|i| i.to_string()).collect::<Vec<_>>() }),
            "",
        ),
        (json!({ "topic": 0 }), ""),
    ] {
        let msg = refused(send_poll(&server, ALICE, bad.clone()).await);
        assert!(msg.contains(says), "{bad}: {msg}");
    }
    assert!(server.connector.sent().of(ME).is_empty());
    // A forum needs a Topic, as for a message.
    let msg = refused(send_poll(&server, FORUM, json!({})).await);
    assert!(msg.contains("topic"), "{msg}");
    send_poll(&server, FORUM, json!({ "topic": 1 }))
        .await
        .unwrap();
}

#[tokio::test]
async fn send_poll_and_vote_are_listed_as_writes_only_with_write() {
    let writer = sending().await;
    let tools = writer.client.list_all_tools().await.unwrap();
    for (name, destructive) in [("send_poll", true), ("vote", false)] {
        let tool = tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} listed"));
        let annotations = tool.annotations.as_ref().unwrap();
        assert_eq!(annotations.read_only_hint, Some(false), "{name}");
        assert_eq!(annotations.destructive_hint, Some(destructive), "{name}");
        assert_eq!(annotations.open_world_hint, Some(true), "{name}");
        assert!(tool.output_schema.is_some(), "{name}");
    }
    let reader = server(Scopes::READ_ONLY).await;
    let listed = reader.client.list_all_tools().await.unwrap();
    assert!(
        !listed
            .iter()
            .any(|t| t.name == "send_poll" || t.name == "vote")
    );
}

/// A file put through a fresh Upload link, as the page would: its `upload_id`.
async fn upload(server: &Server, name: &str, bytes: Vec<u8>) -> String {
    let link = call(server, "upload_file", json!({})).await.unwrap();
    let url = link["url"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1/upload/"), "{url}");
    assert_eq!(link["max_bytes"], 10 * 1024 * 1024);
    let secret = url.rsplit('/').next().unwrap();
    server.links.uploads.receive(secret).unwrap();
    let mime = crate::tg::send_media::sniff(&bytes).unwrap_or("application/octet-stream");
    assert!(server.links.uploads.received(
        secret,
        crate::tg::send_media::FileBytes {
            name: name.into(),
            mime_type: mime.into(),
            bytes: Arc::new(bytes),
        },
    ));
    link["upload_id"].as_str().unwrap().to_string()
}

async fn send_media(server: &Server, chat: ChatId, extra: Value) -> Result<Value, (i32, String)> {
    let mut arguments = json!({ "chat_id": fake_issued_id(chat), "kind": "document" });
    arguments
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    call(server, "send_media", arguments).await
}

#[tokio::test]
async fn a_dry_run_shows_what_and_where_and_sends_nothing_then_the_file_goes_once() {
    let server = sending().await;
    let png = crate::tg::send_media::tests::png();
    let size = png.len();
    let id = upload(&server, "cat.png", png).await;
    let preview = send_media(
        &server,
        ALICE,
        json!({
            "upload_id": id, "kind": "photo", "caption": "**Look**: [here](https://example.com)",
            "reply_to": 5, "dry_run": true,
        }),
    )
    .await
    .unwrap();
    assert_eq!(preview["status"], "preview");
    assert_eq!(preview["chat_id"], fake_issued_id(ALICE));
    assert_eq!(preview["chat_title"], "a chat");
    assert_eq!(preview["reply_to"], 5);
    assert!(preview["reply_snippet"].is_string(), "{preview}");
    assert_eq!(
        preview["file"],
        json!({ "name": "cat.png", "mime_type": "image/png", "size_bytes": size })
    );
    assert_eq!(preview["caption"], "Look: here");
    assert_eq!(
        preview["caption_formatting"],
        json!([
            { "format": "bold", "text": "Look" },
            { "format": "link", "text": "here", "url": "https://example.com" },
        ])
    );
    assert!(preview.get("message_id").is_none());
    assert!(server.connector.sent().of(ME).is_empty(), "nothing sent");

    let sent = send_media(
        &server,
        ALICE,
        json!({ "upload_id": id, "kind": "photo", "caption": "**Look**: [here](https://example.com)", "reply_to": 5 }),
    )
    .await
    .unwrap();
    assert_eq!(sent["status"], "sent");
    assert_eq!(sent["message_id"], FIRST_SENT_ID);
    assert_eq!(sent["reply_to"], 5);
    let held = server.connector.sent().of(ME);
    let media = held[0].media.clone().expect("a file");
    assert_eq!(media.kind, crate::tg::send_media::SendKind::Photo);
    assert_eq!((media.name.as_str(), media.size), ("cat.png", size));
    assert_eq!(held[0].text.text, "Look: here");

    // Sent: the file is gone from the server.
    let msg = invalid_params(send_media(&server, ALICE, json!({ "upload_id": id })).await);
    assert!(msg.contains("sent already"), "{msg}");
    // The same bytes and caption again within a minute are not sent again.
    let again = upload(&server, "cat.png", crate::tg::send_media::tests::png()).await;
    let msg = invalid_params(
        send_media(
            &server,
            ALICE,
            json!({ "upload_id": again, "kind": "photo", "caption": "**Look**: [here](https://example.com)" }),
        )
        .await,
    );
    assert!(msg.contains("already sent"), "{msg}");
    // What the server sent, it may delete.
    assert_eq!(
        delete(&server, ALICE, &[FIRST_SENT_ID]).await.unwrap()["deleted"],
        1
    );
}

#[tokio::test]
async fn a_voice_message_carries_its_length_and_a_forum_needs_a_topic() {
    let server = sending().await;
    let id = upload(
        &server,
        "note.ogg",
        crate::tg::send_media::tests::ogg_opus(4),
    )
    .await;
    let msg =
        refused(send_media(&server, FORUM, json!({ "upload_id": id, "kind": "voice" })).await);
    assert!(msg.contains("topic"), "{msg}");
    let sent = send_media(
        &server,
        FORUM,
        json!({ "upload_id": id, "kind": "voice", "topic": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(sent["file"]["duration_s"], 4);
    assert_eq!(
        server.connector.sent().of(ME)[0]
            .media
            .as_ref()
            .unwrap()
            .duration_s,
        Some(4)
    );
}

#[tokio::test]
async fn a_file_that_isnt_there_or_doesnt_fit_its_kind_never_reaches_telegram() {
    let server = sending().await;
    let link = call(&server, "upload_file", json!({})).await.unwrap();
    let waiting = link["upload_id"].as_str().unwrap();
    let msg = invalid_params(send_media(&server, ALICE, json!({ "upload_id": waiting })).await);
    assert!(msg.contains("nothing was uploaded"), "{msg}");
    let msg = invalid_params(send_media(&server, ALICE, json!({ "upload_id": "up_nope" })).await);
    assert!(msg.contains("call upload_file"), "{msg}");

    let text = upload(&server, "notes.txt", b"hello".to_vec()).await;
    for (extra, says) in [
        (json!({ "kind": "photo" }), "send other files as `document`"),
        (json!({ "kind": "voice" }), "OGG with Opus"),
        (json!({ "caption": "x".repeat(1025) }), "at most 1024"),
        (json!({ "topic": 0 }), "positive"),
    ] {
        let mut arguments = json!({ "upload_id": text });
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let msg = refused(send_media(&server, ALICE, arguments).await);
        assert!(msg.contains(says), "{msg}");
    }
    assert!(server.connector.sent().of(ME).is_empty());
    // Refused calls leave the file for a corrected one.
    send_media(&server, ALICE, json!({ "upload_id": text }))
        .await
        .unwrap();

    // Three links at most at once.
    call(&server, "upload_file", json!({})).await.unwrap();
    call(&server, "upload_file", json!({})).await.unwrap();
    let msg = refused(call(&server, "upload_file", json!({})).await);
    assert!(msg.contains("3 upload links are open"), "{msg}");
}

#[tokio::test]
async fn upload_file_and_send_media_need_write() {
    let reader = server(Scopes::READ_ONLY).await;
    let listed = reader.client.list_all_tools().await.unwrap();
    assert!(
        !listed
            .iter()
            .any(|t| t.name == "upload_file" || t.name == "send_media")
    );
    let writer = sending().await;
    let tools = writer.client.list_all_tools().await.unwrap();
    for (name, destructive) in [("upload_file", false), ("send_media", true)] {
        let tool = tools.iter().find(|t| t.name == name).unwrap();
        let annotations = tool.annotations.as_ref().unwrap();
        assert_eq!(annotations.read_only_hint, Some(false), "{name}");
        assert_eq!(annotations.destructive_hint, Some(destructive), "{name}");
        assert!(tool.output_schema.is_some(), "{name}");
    }
}
