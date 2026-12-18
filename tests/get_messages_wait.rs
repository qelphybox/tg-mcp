//! get_messages `wait` through the whole server (#175): a bounded long poll
//! on `after_id`. Pushes only wake the waiter; history, re-read through the
//! Account's limiter, is what it returns.

mod common;

use std::time::{Duration, Instant};

use common::{TestServer, account, start_with};
use serde_json::{Value, json};
use tg_mcp::tg::{
    chats::{ChatId, ChatKind, ChatSummary},
    fake::{FakeData, fake_issued_id},
    messages::RawHistoryMessage,
};

const ME: i64 = 42;
const ALICE: ChatId = ChatId::User(101);
/// The newest message before the test: the cursor waited from.
const LAST: i32 = 10;
/// 2026-11-06T00:00:00Z
const DAY: i32 = 1_793_923_200;

fn message(id: i32, out: bool) -> RawHistoryMessage {
    RawHistoryMessage {
        comments: None,
        post_author: None,
        id,
        date: DAY + id,
        from: None,
        out,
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
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

struct World {
    server: TestServer,
    client: Client,
    client_id: String,
    tokens: Value,
}

async fn world() -> World {
    let data = FakeData::new(account(ME, "Me"))
        .with_chats(vec![ChatSummary {
            id: ALICE.to_string(),
            title: "Alice".into(),
            kind: ChatKind::Private,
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
            ALICE,
            (1..=LAST).map(|id| message(id, id % 2 == 0)).collect(),
        );
    let server = start_with(vec![data]).await;
    let (client_id, tokens) = server.login().await;
    let client = server.mcp(tokens["access_token"].as_str().unwrap()).await;
    World {
        server,
        client,
        client_id,
        tokens,
    }
}

async fn get(client: &Client, arguments: Value) -> Result<Value, String> {
    client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("get_messages")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .map(|r| r.structured_content.expect("structured output"))
        .map_err(|e| e.to_string())
}

async fn wait(client: &Client, seconds: u32) -> Result<Value, String> {
    get(
        client,
        json!({ "chat_id": fake_issued_id(ALICE), "after_id": LAST, "wait": seconds }),
    )
    .await
}

fn ids(page: &Value) -> Vec<i64> {
    page["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}

impl World {
    fn reads(&self) -> usize {
        self.server.connector.inbox().reads(ME)
    }

    /// Until the server has read the history `n` times in all.
    async fn read_times(&self, n: usize) {
        let start = Instant::now();
        while self.reads() < n {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "only {} reads",
                self.reads()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn arrive(&self, id: i32, out: bool, push: bool) {
        self.server
            .connector
            .arrive(ME, ALICE, message(id, out), push);
    }
}

#[tokio::test]
async fn a_pushed_reply_wakes_the_waiter_at_once_with_one_more_read() {
    let w = world().await;
    let started = Instant::now();
    let (page, ()) = tokio::join!(wait(&w.client, 20), async {
        w.read_times(1).await;
        // The Account's own message first: it doesn't end the wait.
        w.arrive(11, true, true);
        tokio::time::sleep(Duration::from_millis(200)).await;
        w.arrive(12, false, true);
    });
    let page = page.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "woken by the push"
    );
    assert_eq!(ids(&page), [12, 11], "the reply and the account's own");
    assert_eq!(page["waited"], 0);
    assert_eq!(w.reads(), 2, "the first read and one for the reply's push");
}

#[tokio::test]
async fn a_reply_already_there_returns_at_once() {
    let w = world().await;
    w.arrive(11, false, false);
    let page = wait(&w.client, 20).await.unwrap();
    assert_eq!(ids(&page), [11]);
    assert_eq!(page["waited"], 0);
    assert_eq!(w.reads(), 1);
}

#[tokio::test]
async fn the_deadline_returns_an_empty_page_continuing_from_the_same_cursor() {
    let w = world().await;
    let started = Instant::now();
    let page = wait(&w.client, 1).await.unwrap();
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(ids(&page), Vec::<i64>::new());
    assert_eq!(page["next_after_id"], LAST);
    assert_eq!(page["waited"], 1);
    assert_eq!(w.reads(), 2, "at once and at the deadline");
}

#[tokio::test]
async fn the_accounts_own_message_alone_doesnt_end_the_wait() {
    let w = world().await;
    let (page, ()) = tokio::join!(wait(&w.client, 2), async {
        w.read_times(1).await;
        w.arrive(11, true, true);
    });
    let page = page.unwrap();
    assert_eq!(page["waited"], 2, "waited to the end");
    assert_eq!(ids(&page), [11], "then returned what is newer");
    assert_eq!(page.get("next_after_id"), None);
}

#[tokio::test]
async fn a_service_message_alone_doesnt_end_the_wait_a_reply_after_it_does() {
    let w = world().await;
    let (page, ()) = tokio::join!(wait(&w.client, 20), async {
        w.read_times(1).await;
        // Someone joins, a message is pinned: pushed, but no answer.
        let mut joined = message(11, false);
        joined.text = "[service message]".into();
        w.server.connector.arrive(ME, ALICE, joined, true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        w.arrive(12, false, true);
    });
    let page = page.unwrap();
    assert_eq!(
        ids(&page),
        [12, 11],
        "the reply ends it, the service message with it"
    );
    assert_eq!(page["waited"], 0);
}

#[tokio::test]
async fn a_missed_push_is_caught_by_the_recheck() {
    let w = world().await;
    let (page, ()) = tokio::join!(wait(&w.client, 15), async {
        w.read_times(1).await;
        w.arrive(11, false, false);
    });
    let page = page.unwrap();
    assert_eq!(ids(&page), [11]);
    assert_eq!(page["waited"], 10, "found at the 10 s recheck");
    assert_eq!(w.reads(), 2);
}

#[tokio::test]
async fn a_grant_waits_four_times_at_once_and_a_fifth_is_refused_not_queued() {
    let w = world().await;
    let waits = tokio::spawn({
        let (client, n) = (
            w.server
                .mcp(w.tokens["access_token"].as_str().unwrap())
                .await,
            4,
        );
        async move {
            let calls = (0..n).map(|_| wait(&client, 3));
            futures_util::future::join_all(calls).await
        }
    });
    w.read_times(4).await;
    let err = wait(&w.client, 3).await.unwrap_err();
    assert!(err.contains("already has 4"), "{err}");
    for page in waits.await.unwrap() {
        assert_eq!(page.unwrap()["waited"], 3);
    }
    // The four ended: a wait is taken again.
    w.arrive(11, false, false);
    assert_eq!(ids(&wait(&w.client, 3).await.unwrap()), [11]);
}

#[tokio::test]
async fn cancelling_a_wait_stops_it() {
    let w = world().await;
    // A client that gives up (its request future dropped) sends
    // notifications/cancelled.
    let gave_up = tokio::time::timeout(Duration::from_millis(500), wait(&w.client, 20)).await;
    assert!(gave_up.is_err());
    // The server hears of it and stops waiting.
    let start = Instant::now();
    while w.server.connector.waiting() > 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "still waiting");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let reads = w.reads();
    // Four more waits fit: the cancelled one left.
    let calls = (0..4).map(|_| wait(&w.client, 1));
    for page in futures_util::future::join_all(calls).await {
        assert_eq!(page.unwrap()["waited"], 1);
    }
    assert_eq!(w.reads(), reads + 8, "the cancelled wait read no more");
}

#[tokio::test]
async fn revoking_the_grant_ends_its_wait_with_an_error() {
    let w = world().await;
    let (err, ()) = tokio::join!(wait(&w.client, 20), async {
        w.read_times(1).await;
        let revoked = w
            .server
            .post_form(
                "/revoke",
                &[
                    ("token", w.tokens["refresh_token"].as_str().unwrap()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", &w.client_id),
                ],
                None,
            )
            .await;
        assert!(revoked.status().is_success());
    });
    let err = err.unwrap_err();
    assert!(err.contains("closed while waiting"), "{err}");
}

#[tokio::test]
async fn wait_needs_after_id_and_at_most_25_seconds() {
    let w = world().await;
    let chat = fake_issued_id(ALICE);
    for (arguments, says) in [
        (
            json!({ "chat_id": chat, "wait": 5 }),
            "wait only applies to after_id",
        ),
        (
            json!({ "chat_id": chat, "before_id": 5, "wait": 5 }),
            "wait only applies to after_id",
        ),
        (
            json!({ "chat_id": chat, "after_id": LAST, "wait": 26 }),
            "between 1 and 25",
        ),
        (
            json!({ "chat_id": chat, "after_id": LAST, "wait": 0 }),
            "between 1 and 25",
        ),
    ] {
        let err = get(&w.client, arguments).await.unwrap_err();
        assert!(err.contains(says), "{says}: {err}");
    }
    assert_eq!(w.reads(), 0, "refused before Telegram");
}
