//! `edit-pin-read` (#209): a `write` Grant edits its own message in A and the
//! Peer reads the new text marked edited; it pins that message silently and
//! unpins it, as Telegram flags it; the Peer mentions the Test account in G
//! and `mark_read` with `mentions` brings list_chats' `unread_mentions` to 0.
//! Telegram's refusals (editing the Peer's message, pinning in a channel the
//! Test account has no right to pin in) say what happened and that nothing
//! changed.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::util::{messages_from, refused, stops_everything};
use crate::{
    fixtures::{Fixtures, PUBLIC_CHANNEL},
    run::{McpSession, Run, Scenario},
    world::{PeerPlace, UnreadCounts},
};

pub const SCENARIO: Scenario = Scenario {
    id: "edit-pin-read",
    title: "edit_message seen by the Peer, a silent pin and unpin, mark_read mentions clears unread_mentions, refusals change nothing",
    run: |run| Box::pin(edit_pin_read_cleaning_up(run)),
};

/// What the run wrote, to delete afterwards.
#[derive(Default)]
struct Undo {
    a: String,
    g: String,
    /// The Test account's message in A, and the pin's service message.
    sent: Vec<i64>,
    /// The Peer's message in A (its id).
    posted: Option<i32>,
    /// The Peer's mention in G (its id).
    mentioned: Option<i32>,
}

async fn edit_pin_read_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = edit_pin_read(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let cleaned = clean_up(run, &undo).await;
        if result.is_ok() {
            cleaned?;
            run.passed("cleaned up: the first pin's notice and the Peer's messages deleted; the edited message, pinned, left for the Human check");
        }
    }
    result
}

async fn clean_up(run: &Run, undo: &Undo) -> Result<()> {
    let mut notes = Vec::new();
    for id in &undo.sent {
        if let Err(e) = run.world.driver.delete_message(&undo.a, *id).await {
            notes.push(format!("deleting message {id}: {e:#}"));
        }
    }
    if let Some(id) = undo.posted
        && let Err(e) = run
            .world
            .peer
            .delete_posts(run.world.test_account, PeerPlace::A, &[id])
            .await
    {
        notes.push(format!("deleting the Peer's message in A: {e:#}"));
    }
    if let Some(id) = undo.mentioned
        && let Err(e) = run
            .world
            .peer
            .delete_posts(run.world.test_account, PeerPlace::G, &[id])
            .await
    {
        notes.push(format!("deleting the Peer's mention in G: {e:#}"));
    }
    // Deleting a mention leaves Telegram's count where it was.
    if !undo.g.is_empty()
        && let Err(e) = run.world.driver.see_unread(&undo.g).await
    {
        notes.push(format!("seeing G's mentions: {e:#}"));
    }
    ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
    Ok(())
}

async fn edit_pin_read(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let peer = run.world.peer_account;
    let writer = run.login(&["write"]).await?;
    let fixtures = Fixtures::resolve(&writer, peer).await?;
    let a = fixtures.a.clone();
    let g = fixtures.g.clone();
    undo.a = a.clone();
    undo.g = g.clone();

    // 1. Send in A, edit it: Telegram holds the new text, the Peer sees it edited.
    let first = run.mark("§edit before");
    let sent = writer
        .call(
            "send_message",
            json!({ "chat_id": a, "text": first, "format": "plain" }),
        )
        .await?;
    let id = sent["message_id"]
        .as_i64()
        .with_context(|| format!("send_message answered {sent}"))?;
    undo.sent.push(id);
    let second = run.mark("§edit after");
    let edited = writer
        .call(
            "edit_message",
            json!({ "chat_id": a, "message_id": id, "text": second, "format": "plain" }),
        )
        .await?;
    ensure!(
        edited == json!({ "status": "edited", "chat_id": a, "message_id": id }),
        "edit_message answered {edited}"
    );
    let held = run
        .world
        .driver
        .message(&a, id)
        .await?
        .with_context(|| format!("Telegram holds no message {id} in A"))?;
    ensure!(
        held.text == second,
        "after the edit Telegram holds {}",
        run.describe(&held.text)
    );
    let mut seen = None;
    for _ in 0..10 {
        seen = run
            .world
            .peer
            .edited_from_test_account(test_account, &second)
            .await?;
        if seen.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    ensure!(
        seen == Some(true),
        "the Peer sees {} as {seen:?} (Some(true): marked edited)",
        run.describe(&second)
    );
    let again = writer
        .call(
            "edit_message",
            json!({ "chat_id": a, "message_id": id, "text": second, "format": "plain" }),
        )
        .await?;
    ensure!(
        again["status"] == "unchanged",
        "the same text again answered {again}"
    );
    run.passed("edit_message in A: Telegram holds the new text, the Peer reads it marked edited; the same text again is `unchanged`, no error");

    // 2. Pin it silently and unpin it, as Telegram flags it. Telegram flags
    // no pin's service message silent, notifying or not (seen on the Test
    // account), so whether it notified is a Human check: the message is
    // pinned silently again and left for it.
    let notice = pin(run, &writer, &a, id).await?;
    if let Some(n) = notice {
        undo.sent.push(i64::from(n));
    }
    let unpinned = writer
        .call(
            "pin_message",
            json!({ "chat_id": a, "message_id": id, "unpin": true }),
        )
        .await?;
    ensure!(
        unpinned == json!({ "status": "unpinned", "chat_id": a, "message_id": id }),
        "pin_message unpin answered {unpinned}"
    );
    ensure!(
        run.world.driver.pinned(&a, id).await? != Some(true),
        "after unpinning, Telegram still flags {id} pinned"
    );
    let again = pin(run, &writer, &a, id).await?;
    // Left for the Human check: the message and its pin.
    undo.sent.retain(|m| *m != id);
    run.passed(format!(
        "pin_message in A: pinned (notified: false) and unpinned as Telegram flags it{}, then pinned silently again for the Human check",
        if again.is_some() {
            ", each pin's service message in A"
        } else {
            ""
        }
    ));
    run.human(
        "Chat A (the Test account) on the Peer's phone: is the latest \"§edit after\" message pinned, and did both of its pins arrive without a notification (no sound, no banner; only the \"pinned\" line in the chat)?",
        "yes (then unpin it and delete it and the pinned lines)",
    );

    // 3. The Peer mentions the Test account in G; mark_read mentions clears it.
    run.world.driver.see_unread(&g).await?;
    let mention = run.mark("§mark_read you are mentioned");
    undo.mentioned = run
        .world
        .peer
        .mention(test_account, PeerPlace::G, &mention)
        .await?;
    // The fake world takes no messages at run time: G's mention is a seeded one.
    let shown = wait_for_mention(&writer, &g).await?;
    let marked = writer
        .call(
            "mark_read",
            json!({ "chat_id": g, "mentions": true, "reactions": true }),
        )
        .await?;
    ensure!(
        marked == json!({ "chat_id": g, "mentions": true, "reactions": true }),
        "mark_read answered {marked}"
    );
    let after = wait_for_cleared(&writer, &g).await?;
    if let Some(held) = run.world.driver.unread_counts(&g).await? {
        ensure!(
            held == UnreadCounts::default(),
            "after mark_read, Telegram counts {held:?} in G"
        );
    }
    run.passed(format!(
        "mark_read mentions and reactions in G: unread_mentions went from {} to {}, unread_reactions to {}, as Telegram counts them",
        shown.mentions, after.mentions, after.reactions
    ));

    // 4. Refusals: the Peer's message is not the Test account's to edit.
    undo.posted = run
        .world
        .peer
        .post(test_account, PeerPlace::A, &run.mark("§edit not yours"))
        .await?;
    let theirs = *messages_from(&writer, &a, peer, None, 20)
        .await?
        .first()
        .context("no message from the Peer in A")?;
    let before = run.world.driver.message(&a, theirs).await?;
    let msg = refused(
        "editing the Peer's message",
        writer
            .try_call(
                "edit_message",
                json!({ "chat_id": a, "message_id": theirs, "text": run.mark("§edit hijacked") }),
            )
            .await?,
        "was not sent by this account",
    )?;
    ensure!(msg.contains("nothing was changed"), "{msg}");
    ensure!(
        run.world.driver.message(&a, theirs).await? == before,
        "a refused edit changed the Peer's message {theirs}"
    );

    // …and a channel it never joined is not its to pin in.
    let found = writer
        .call(
            "find_chats",
            json!({ "query": format!("@{PUBLIC_CHANNEL}") }),
        )
        .await?;
    let channel = found["chats"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| {
            c["username"]
                .as_str()
                .is_some_and(|u| u.eq_ignore_ascii_case(PUBLIC_CHANNEL))
        })
        .and_then(|c| c["id"].as_str())
        .with_context(|| format!("find_chats @{PUBLIC_CHANNEL}: {found}"))?
        .to_string();
    let page = writer
        .call("get_messages", json!({ "chat_id": channel, "limit": 1 }))
        .await?;
    let newest = page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|m| m["id"].as_i64())
        .with_context(|| format!("get_messages read nothing of @{PUBLIC_CHANNEL}: {page}"))?;
    let msg = refused(
        "pinning in a channel without the right",
        writer
            .try_call(
                "pin_message",
                json!({ "chat_id": channel, "message_id": newest }),
            )
            .await?,
        "nothing was changed",
    )?;
    ensure!(msg.contains("no right to pin"), "{msg}");
    run.passed(format!(
        "refusals: editing the Peer's message (not the author) and pinning in @{PUBLIC_CHANNEL} (no right) each say so and that nothing was changed; the Peer's message is as it was"
    ));
    Ok(())
}

/// G's counts once list_chats shows a mention (about 20 s at most).
async fn wait_for_mention(session: &McpSession, g: &str) -> Result<UnreadCounts> {
    let mut last = UnreadCounts::default();
    for _ in 0..10 {
        last = counts(session, g).await?;
        if last.mentions > 0 {
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    bail!("G's unread_mentions stayed {}", last.mentions)
}

/// G's counts once list_chats shows none (about 20 s at most).
async fn wait_for_cleared(session: &McpSession, g: &str) -> Result<UnreadCounts> {
    let mut last = UnreadCounts::default();
    for _ in 0..10 {
        last = counts(session, g).await?;
        if last == UnreadCounts::default() {
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    bail!("after mark_read, list_chats still counts {last:?} in G")
}

/// G's counts in list_chats, 0 when absent.
async fn counts(session: &McpSession, g: &str) -> Result<UnreadCounts> {
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let mut args = json!({ "limit": 100 });
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = session.call("list_chats", args).await?;
        if let Some(chat) = page["chats"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["id"] == json!(g))
        {
            let n = |field: &str| chat.get(field).and_then(Value::as_u64).unwrap_or(0);
            return Ok(UnreadCounts {
                mentions: n("unread_mentions"),
                reactions: n("unread_reactions"),
            });
        }
        cursor = page["next_cursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    bail!("G is not in list_chats")
}

/// Pins message `id` of `a` silently, checks the answer and that Telegram
/// flags it pinned; its service message as the Driver holds it.
async fn pin(run: &Run, writer: &McpSession, a: &str, id: i64) -> Result<Option<i32>> {
    let pinned = writer
        .call("pin_message", json!({ "chat_id": a, "message_id": id }))
        .await?;
    ensure!(
        pinned == json!({ "status": "pinned", "chat_id": a, "message_id": id, "notified": false }),
        "pin_message answered {pinned}"
    );
    let flag = run.world.driver.pinned(a, id).await?;
    ensure!(
        flag != Some(false),
        "after pin_message, Telegram doesn't flag {id} pinned"
    );
    let mut notice = None;
    for _ in 0..10 {
        notice = run.world.driver.pin_notice(a, id).await?;
        if notice.is_some() || flag.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    ensure!(
        flag.is_none() || notice.is_some(),
        "Telegram holds no service message for the pin of {id} in A"
    );
    Ok(notice)
}
