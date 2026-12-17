//! `s57`: acceptance §57, react and mark_read. Both act at once, only in the
//! Send allow-list; a reaction is set, replaced and removed as Telegram holds
//! it, odd emoji are refused before Telegram, a chat that restricts reactions
//! refuses the others; mark_read moves the read marker as far as asked, in a
//! whole chat or one forum Topic, and the Peer sees its messages read.
//!
//! The fake Telegram takes no messages at run time and keeps no unread
//! badge: on it the Peer's posts are the seeded ones, and only what was
//! marked read is compared.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::{latest, messages_from, newest_in_topic, refused, stops_everything};
use crate::{
    fixtures::{Fixtures, G_REACTION},
    run::{McpSession, Run, Scenario},
    world::{OutboxRead, PeerPlace, Who},
};

pub const SCENARIO: Scenario = Scenario {
    id: "s57",
    title: "react and mark_read: at once, only in the Send allow-list, as Telegram holds them",
    run: |run| Box::pin(s57_cleaning_up(run)),
};

/// What the run changed, undone at the end.
#[derive(Default)]
struct Undo {
    /// The Peer's messages, by where it wrote them.
    posts: Vec<(PeerPlace, i32)>,
    /// Messages that may carry the Test account's reaction.
    reacted: Vec<(String, i64)>,
    /// G's reactions were turned off: set them back to 👍 only.
    g_off: Option<String>,
    /// G's id, once known.
    g: String,
}

async fn s57_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = s57(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let notes = clean_up(run, &undo).await;
        if result.is_ok() {
            ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
            run.passed(
                "cleaned up: the Peer's messages deleted, no reaction left, G allows 👍 again",
            );
        }
    }
    result
}

async fn s57(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let peer_account = run.world.peer_account;
    let test_account = run.world.test_account;
    let probe = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&probe, peer_account).await?;
    let (a, forum, g) = (
        fixtures.a.clone(),
        fixtures.forum.clone(),
        fixtures.g.clone(),
    );
    undo.g = g.clone();
    let session = run
        .login_sending(Who::TestAccount, &["send"], &[&a, &forum, &g])
        .await?;

    // 2. A reaction on a message from the Peer, as Telegram holds it.
    post(run, undo, PeerPlace::A, "§57 react to me").await?;
    let n = *messages_from(&session, &a, peer_account, None, 20)
        .await?
        .first()
        .context("no message from the Peer in A")?;
    undo.reacted.push((a.clone(), n));
    ensure!(
        mine(run, &a, n).await?.is_none(),
        "message {n} in A already carries a reaction of the Test account"
    );
    let set = react(&session, &a, n, json!("👍")).await?;
    ensure!(
        set == json!({ "status": "set", "chat_id": a, "message_id": n, "emoji": "👍" }),
        "react 👍 answered {set}"
    );
    ensure!(
        mine(run, &a, n).await?.as_deref() == Some("👍"),
        "Telegram doesn't hold the 👍 on {n}"
    );
    run.passed("react 👍 on the Peer's message in A: set at once, and Telegram holds it");

    // 3. Replace; the same again changes nothing.
    let heart = react(&session, &a, n, json!("❤️")).await?;
    ensure!(
        heart["status"] == "set" && heart["emoji"] == "❤",
        "react ❤️ answered {heart}"
    );
    ensure!(
        mine(run, &a, n).await?.as_deref() == Some("❤"),
        "Telegram doesn't hold ❤ (alone) on {n}"
    );
    let again = react(&session, &a, n, json!("❤️")).await?;
    ensure!(again == heart, "the same react again answered {again}");
    run.passed("❤️ replaces 👍 as Telegram's own ❤; the same call again answers the same");

    // 4. null removes; leaving emoji out is an error.
    let removed = react(&session, &a, n, Value::Null).await?;
    ensure!(
        removed == json!({ "status": "removed", "chat_id": a, "message_id": n }),
        "react null answered {removed}"
    );
    ensure!(
        mine(run, &a, n).await?.is_none(),
        "Telegram still holds a reaction on {n}"
    );
    let again = react(&session, &a, n, Value::Null).await?;
    ensure!(again == removed, "removing again answered {again}");
    refused(
        "react without emoji",
        session
            .try_call("react", json!({ "chat_id": a, "message_id": n }))
            .await?,
        "emoji",
    )?;
    run.passed("emoji null removes it (twice, no error); leaving emoji out is an error naming it");

    // 5. Custom, paid and unknown emoji never reach Telegram.
    for (emoji, says) in [
        ("custom", "custom emoji reactions are not supported"),
        (
            "5368324170671202286",
            "custom emoji reactions are not supported",
        ),
        ("paid", "paid reactions (Telegram Stars) are not supported"),
        ("🦖", "🦖 is not one of Telegram's standard reactions"),
    ] {
        refused(
            &format!("react {emoji}"),
            session
                .try_call(
                    "react",
                    json!({ "chat_id": a, "message_id": n, "emoji": emoji }),
                )
                .await?,
            says,
        )?;
    }
    ensure!(
        mine(run, &a, n).await?.is_none(),
        "a refused reaction reached {n}"
    );
    run.passed(
        "custom, a custom emoji's id, paid and 🦖 are refused; no reaction reached Telegram",
    );

    // 6. G allows only 👍.
    let in_g = latest(&session, &g, 3).await?;
    let (k, k2) = (
        *in_g.first().context("G has no message")?,
        *in_g.get(1).context("G has one message only")?,
    );
    undo.reacted.push((g.clone(), k));
    refused(
        "react ❤ in G",
        react_try(&session, &g, k, json!("❤")).await?,
        "doesn't allow the reaction ❤ (REACTION_INVALID)",
    )?;
    let set = react(&session, &g, k, json!(G_REACTION)).await?;
    ensure!(set["status"] == "set", "react 👍 in G answered {set}");
    ensure!(
        mine(run, &g, k).await?.as_deref() == Some(G_REACTION),
        "Telegram doesn't hold the 👍 in G"
    );
    run.passed("G allows only 👍: ❤ is refused with REACTION_INVALID, 👍 is set");
    if run.world.driver.allow_reactions(&g, None).await? {
        undo.g_off = Some(g.clone());
        undo.reacted.push((g.clone(), k2));
        refused(
            "react 👍 in G with reactions off",
            react_try(&session, &g, k2, json!(G_REACTION)).await?,
            "REACTION_INVALID",
        )?;
        ensure!(
            mine(run, &g, k2).await?.is_none(),
            "a refused reaction reached G"
        );
        run.passed("G with reactions off: 👍 is refused with REACTION_INVALID, nothing shows");
        run.world
            .driver
            .allow_reactions(&g, Some(G_REACTION))
            .await?;
        undo.g_off = None;
    }
    // The fake can't change G's reactions at run time: that step is real only.
    let removed = react(&session, &g, k, Value::Null).await?;
    ensure!(
        removed["status"] == "removed",
        "removing in G answered {removed}"
    );

    // 7. Outside the Send allow-list.
    let b = fixtures.b.clone();
    let in_b = *latest(&session, &b, 1)
        .await?
        .first()
        .context("B has no message")?;
    let b_read = run.world.driver.read_state(&b, None).await?;
    refused(
        "react in B",
        react_try(&session, &b, in_b, json!("👍")).await?,
        "is not one of the chats this connection may send to",
    )?;
    refused(
        "mark_read B",
        session
            .try_call("mark_read", json!({ "chat_id": b }))
            .await?,
        "is not one of the chats this connection may send to",
    )?;
    ensure!(
        mine(run, &b, in_b).await?.is_none(),
        "the refused reaction reached B"
    );
    ensure!(
        run.world.driver.read_state(&b, None).await? == b_read,
        "the refused mark_read moved B's read marker"
    );
    run.passed("B, outside the Send allow-list: react and mark_read refused, B unchanged");

    // 8. mark_read moves A's read marker as far as asked.
    const WORDS: [&str; 3] = ["§57 one", "§57 two", "§57 three"];
    let mut posted = false;
    for word in WORDS {
        posted |= post(run, undo, PeerPlace::A, word).await?.is_some();
    }
    let xs = if posted {
        // The Test account sees the Peer's messages a moment after they are
        // sent: wait for exactly these three, never older ones.
        seen_in_a(run, &session, &a, &WORDS).await?
    } else {
        // The Peer's 3 newest among A's latest 20 (A also holds s22's files).
        let mut xs = messages_from(&session, &a, peer_account, None, 20).await?;
        xs.truncate(3);
        xs.reverse();
        xs
    };
    let (x1, x3) = (xs[0], *xs.last().context("no message from the Peer")?);
    let before = run.world.driver.read_state(&a, None).await?;
    ensure!(
        i64::from(before.up_to) < x1,
        "A was already read up to {} before mark_read (reading marks nothing read)",
        before.up_to
    );
    let answer = session
        .call("mark_read", json!({ "chat_id": a, "up_to": x1 }))
        .await?;
    ensure!(
        answer == json!({ "chat_id": a, "up_to": x1 }),
        "mark_read up_to answered {answer}"
    );
    let state = run.world.driver.read_state(&a, None).await?;
    ensure!(
        i64::from(state.up_to) == x1,
        "after up_to {x1}, A is read up to {}",
        state.up_to
    );
    if let Some(now) = state.unread
        && xs.len() == 3
    {
        ensure!(now == 2, "after up_to X1, A's badge shows {now}, not 2");
    }
    let answer = session.call("mark_read", json!({ "chat_id": a })).await?;
    ensure!(
        answer == json!({ "chat_id": a }),
        "mark_read answered {answer}"
    );
    let state = run.world.driver.read_state(&a, None).await?;
    ensure!(
        i64::from(state.up_to) >= x3 && state.unread.unwrap_or(0) == 0,
        "after mark_read, A is read up to {} with {:?} unread",
        state.up_to,
        state.unread
    );
    let again = session.call("mark_read", json!({ "chat_id": a })).await?;
    ensure!(again == answer, "mark_read again answered {again}");
    // Whether the Peer gets the read receipt is Telegram's delivery, not the
    // server's: the Test account's own read marker above is what mark_read
    // changes. The run says what the Peer saw rather than failing on it.
    let peer_view = match peer_sees_read(run, test_account).await? {
        None => String::new(),
        Some(seen) if seen.all_read() => ", the Peer sees them read".to_string(),
        Some(first) => {
            let online = run.world.driver.go_online().await?;
            let after = peer_sees_read(run, test_account)
                .await?
                .unwrap_or(first.clone());
            format!(
                "; note: the Peer sees its messages in A read up to its {} of {} (getOutboxReadDate: {}){}",
                first.read_up_to,
                first.newest,
                first.newest_read_date,
                match (online, after.all_read()) {
                    (true, true) => ", and read once the Test account showed online".to_string(),
                    (true, false) => format!(
                        ", still {} of {} once the Test account showed online (getOutboxReadDate: {}): Telegram doesn't deliver this read receipt",
                        after.read_up_to, after.newest, after.newest_read_date
                    ),
                    (false, _) => String::new(),
                }
            )
        }
    };
    run.passed(format!("mark_read A up_to X1 reads exactly that far; without up_to up to the latest, badge gone; again answers the same{peer_view}"));

    // 9. One Topic of the forum.
    let releases = fixtures.releases;
    let in_releases = post(
        run,
        undo,
        PeerPlace::Forum {
            topic: releases as i32,
        },
        "§57 in releases",
    )
    .await?;
    let in_general = post(run, undo, PeerPlace::Forum { topic: 1 }, "§57 in general").await?;
    let r = match in_releases {
        Some(id) => i64::from(id),
        None => newest_in_topic(&session, &forum, releases).await?,
    };
    let general = match in_general {
        Some(id) => i64::from(id),
        None => newest_in_topic(&session, &forum, 1).await?,
    };
    let answer = session
        .call("mark_read", json!({ "chat_id": forum, "topic": releases }))
        .await?;
    ensure!(
        answer["chat_id"] == json!(forum) && answer["topic"] == json!(releases),
        "mark_read topic Releases answered {answer}"
    );
    let state = run
        .world
        .driver
        .read_state(&forum, Some(releases as i32))
        .await?;
    ensure!(
        i64::from(state.up_to) >= r,
        "Releases is read up to {}, not {r}",
        state.up_to
    );
    if in_general.is_some() {
        let general_state = run.world.driver.read_state(&forum, Some(1)).await?;
        ensure!(
            i64::from(general_state.up_to) < general,
            "marking Releases read also read General (up to {})",
            general_state.up_to
        );
    }
    let answer = session
        .call("mark_read", json!({ "chat_id": forum, "topic": 1 }))
        .await?;
    ensure!(
        answer["topic"] == json!(1),
        "mark_read topic 1 answered {answer}"
    );
    let state = run.world.driver.read_state(&forum, Some(1)).await?;
    ensure!(
        i64::from(state.up_to) >= general,
        "General is read up to {}, not {general}",
        state.up_to
    );
    refused(
        "mark_read A with a topic",
        session
            .try_call("mark_read", json!({ "chat_id": a, "topic": releases }))
            .await?,
        "is not a forum",
    )?;
    refused(
        "mark_read topic 99999",
        session
            .try_call("mark_read", json!({ "chat_id": forum, "topic": 99999 }))
            .await?,
        "is not a Topic of this forum",
    )?;
    run.passed("mark_read topic Releases reads Releases only, General stays unread; topic 1 reads General; topic outside a forum and an unknown Topic are refused");
    Ok(())
}

async fn react(session: &McpSession, chat: &str, id: i64, emoji: Value) -> Result<Value> {
    session
        .call(
            "react",
            json!({ "chat_id": chat, "message_id": id, "emoji": emoji }),
        )
        .await
}

async fn react_try(
    session: &McpSession,
    chat: &str,
    id: i64,
    emoji: Value,
) -> Result<std::result::Result<Value, String>> {
    session
        .try_call(
            "react",
            json!({ "chat_id": chat, "message_id": id, "emoji": emoji }),
        )
        .await
}

/// The Test account's reaction on `id`, as Telegram holds it; a moment for
/// Telegram to settle first.
async fn mine(run: &Run, chat: &str, id: i64) -> Result<Option<String>> {
    tokio::time::sleep(Duration::from_millis(300)).await;
    run.world.driver.my_reaction(chat, id).await
}

/// The Peer writes `text` (marked) in `place`; its id, kept for cleaning up.
async fn post(run: &Run, undo: &mut Undo, place: PeerPlace, text: &str) -> Result<Option<i32>> {
    let id = run
        .world
        .peer
        .post(run.world.test_account, place, &run.mark(text))
        .await?;
    if let Some(id) = id {
        undo.posts.push((place, id));
    }
    Ok(id)
}

/// Whether the Peer sees all its messages in A read, within ~5 s.
/// The ids (oldest first) of this run's messages in A starting with each of
/// `starts`, once the server sees all of them (up to ~10 s).
async fn seen_in_a(run: &Run, session: &McpSession, a: &str, starts: &[&str]) -> Result<Vec<i64>> {
    let mut found = Vec::new();
    for _ in 0..10 {
        let page = session
            .call("get_messages", json!({ "chat_id": a, "limit": 20 }))
            .await?;
        let messages: Vec<Value> = page["messages"].as_array().cloned().unwrap_or_default();
        found = starts
            .iter()
            .filter_map(|start| {
                messages.iter().find_map(|m| {
                    let text = m["text"].as_str()?;
                    (text.starts_with(start) && crate::run::is_from_run(text, &run.run_id))
                        .then(|| m["id"].as_i64())
                        .flatten()
                })
            })
            .collect();
        if found.len() == starts.len() {
            found.sort_unstable();
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    anyhow::bail!(
        "the server sees {} of the Peer's {} messages in A after 10 s",
        found.len(),
        starts.len()
    )
}

/// The Peer's view of A once it shows everything read, or its last view
/// after ~15 s.
async fn peer_sees_read(run: &Run, test_account: i64) -> Result<Option<OutboxRead>> {
    let mut seen = None;
    for _ in 0..30 {
        seen = run.world.peer.read_by_test_account(test_account).await?;
        match &seen {
            Some(s) if !s.all_read() => tokio::time::sleep(Duration::from_millis(500)).await,
            _ => break,
        }
    }
    Ok(seen)
}

/// Undoes what the run changed; returns what didn't work.
async fn clean_up(run: &mut Run, undo: &Undo) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(g) = &undo.g_off
        && let Err(e) = run.world.driver.allow_reactions(g, Some(G_REACTION)).await
    {
        notes.push(format!("setting G's reactions back: {e:#}"));
    }
    for place in [PeerPlace::A, PeerPlace::Forum { topic: 1 }] {
        let ids: Vec<i32> = undo
            .posts
            .iter()
            .filter(|(p, _)| same_chat(*p, place))
            .map(|(_, id)| *id)
            .collect();
        if let Err(e) = run
            .world
            .peer
            .delete_posts(run.world.test_account, place, &ids)
            .await
        {
            notes.push(format!("deleting the Peer's messages: {e:#}"));
        }
    }
    // A's reactions go with the Peer's messages; G's messages are the
    // fixture's own, so a reaction left there is reported.
    for (chat, id) in undo.reacted.iter().filter(|(c, _)| *c == undo.g) {
        if !matches!(run.world.driver.my_reaction(chat, *id).await, Ok(None)) {
            notes.push(format!(
                "message {id} in G may still carry a reaction of the Test account"
            ));
        }
    }
    notes
}

fn same_chat(a: PeerPlace, b: PeerPlace) -> bool {
    matches!(
        (a, b),
        (PeerPlace::A, PeerPlace::A) | (PeerPlace::Forum { .. }, PeerPlace::Forum { .. })
    )
}
