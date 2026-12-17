//! `unread` (#162): the Peer mentions the Test account in G and reacts to
//! its message there; list_chats counts both as Telegram does, get_messages
//! `unread` reads exactly those messages and pages them, and reading them
//! leaves them unread in Telegram.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::util::stops_everything;
use crate::{
    fixtures::{Fixtures, G_REACTION},
    run::{McpSession, Run, Scenario},
    world::{PeerPlace, UnreadCounts},
};

pub const SCENARIO: Scenario = Scenario {
    id: "unread",
    title: "Unread mentions and reactions: counted in list_chats, read with get_messages `unread`, left unread",
    run: |run| Box::pin(unread_cleaning_up(run)),
};

/// What the run wrote, to delete afterwards.
#[derive(Default)]
struct Undo {
    g: String,
    /// The Test account's message in G (its id).
    said: Option<i32>,
    /// The Peer's mention in G (the Peer's id).
    mentioned: Option<i32>,
}

async fn unread_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = unread(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let cleaned = clean_up(run, &undo).await;
        if result.is_ok() {
            cleaned?;
            run.passed("cleaned up: the Peer's mention and the Test account's message deleted");
        }
    }
    result
}

async fn clean_up(run: &Run, undo: &Undo) -> Result<()> {
    // Deleting a message leaves Telegram's counts where they were: the
    // phone's "seen" brings them back to 0 for the next run.
    if !undo.g.is_empty() {
        run.world.driver.see_unread(&undo.g).await?;
    }
    if let Some(id) = undo.mentioned {
        run.world
            .peer
            .delete_posts(run.world.test_account, PeerPlace::G, &[id])
            .await?;
    }
    if let Some(id) = undo.said {
        run.world
            .driver
            .delete_message(&undo.g, i64::from(id))
            .await?;
    }
    Ok(())
}

async fn unread(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let g = fixtures.g.clone();
    undo.g = g.clone();
    // What earlier runs left unseen in G, seen, as on the phone.
    run.world.driver.see_unread(&g).await?;
    let before = counts(&session, &g).await?;

    // 1. The Test account writes in G (from another app); the Peer reacts to
    // it and mentions the Test account.
    let said = run.mark("unread: react to me");
    undo.said = run.world.driver.say(&g, &said).await?;
    let mention = run.mark("unread: you are mentioned");
    undo.mentioned = run
        .world
        .peer
        .mention(test_account, PeerPlace::G, &mention)
        .await?;
    let reacted = run
        .world
        .peer
        .react_to(test_account, PeerPlace::G, &said, G_REACTION)
        .await?;
    // The fake world takes neither at run time: it seeds one of each in G.
    let real = undo.mentioned.is_some();
    ensure!(
        real == reacted && real == undo.said.is_some(),
        "the world took some of the Peer's actions and not others"
    );

    // 2. list_chats counts them, as Telegram does (it may take a moment).
    let shown = wait_for_counts(&session, &g, real.then_some(before)).await?;
    if let Some(held) = run.world.driver.unread_counts(&g).await? {
        ensure!(
            held == shown,
            "list_chats shows {shown:?}, Telegram holds {held:?}"
        );
    }
    run.passed(format!(
        "list_chats: G has unread_mentions {} and unread_reactions {}, as Telegram counts them{}",
        shown.mentions,
        shown.reactions,
        if real {
            ", one more of each than before"
        } else {
            ""
        }
    ));
    let unread_only = session
        .call("list_chats", json!({ "unread_only": true, "limit": 100 }))
        .await?;
    ensure!(
        unread_only["chats"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["id"] == json!(g)),
        "list_chats unread_only leaves G out"
    );
    run.passed("list_chats unread_only lists G");

    // 3. get_messages `unread` reads exactly those messages.
    let found = unread_page(&session, &g, "mentions", 100, None).await?;
    let found = found["messages"].as_array().cloned().unwrap_or_default();
    // Telegram's counts lag behind deletions (a deleted message's mention
    // stays counted until seen): on the real world, at most the count.
    let fits = |n: usize, count: u64| {
        if real {
            n as u64 <= count
        } else {
            n as u64 == count
        }
    };
    ensure!(
        fits(found.len(), shown.mentions),
        "unread mentions: {} messages for a count of {}",
        found.len(),
        shown.mentions
    );
    if real {
        ensure!(
            found.first().is_some_and(|m| m["text"] == json!(mention)),
            "the newest unread mention is not the Peer's {}",
            run.describe(&mention)
        );
    }
    let found = unread_page(&session, &g, "reactions", 100, None).await?;
    let found = found["messages"].as_array().cloned().unwrap_or_default();
    ensure!(
        fits(found.len(), shown.reactions),
        "unread reactions: {} messages for a count of {}",
        found.len(),
        shown.reactions
    );
    ensure!(
        found.iter().all(|m| m["outgoing"] == json!(true)),
        "an unread reaction on a message not the Test account's"
    );
    if real {
        let ours = found
            .iter()
            .find(|m| m["text"] == json!(said))
            .with_context(|| {
                format!(
                    "unread reactions don't include {} (the Peer reacted)",
                    run.describe(&said)
                )
            })?;
        ensure!(
            ours["reactions"][G_REACTION] == json!(1),
            "{} has reactions {}",
            run.describe(&said),
            ours["reactions"]
        );
    }
    run.passed(
        "get_messages unread: \"mentions\" and \"reactions\" return the counted messages, the Peer's mention newest and its reaction among them",
    );

    // 4. Paged like the history: one at a time, older with before_id.
    let mut seen = Vec::new();
    let mut before_id = None;
    let listed = unread_page(&session, &g, "mentions", 100, None).await?["messages"]
        .as_array()
        .map_or(0, Vec::len);
    for _ in 0..listed {
        let page = unread_page(&session, &g, "mentions", 1, before_id).await?;
        let ids: Vec<i64> = page["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_i64())
            .collect();
        ensure!(ids.len() == 1, "a page of 1 held {ids:?}");
        seen.push(ids[0]);
        before_id = page["next_before_id"].as_i64();
        if before_id.is_none() {
            break;
        }
    }
    ensure!(
        seen.len() == listed && seen.windows(2).all(|w| w[0] > w[1]),
        "paging one by one gave {seen:?} for {listed} in one page"
    );
    run.passed("unread mentions page one by one with before_id, newest first, each once");

    // 5. Reading them marked nothing read, in Telegram either.
    let after = counts(&session, &g).await?;
    ensure!(
        after == shown,
        "after reading, list_chats counts {after:?}, not {shown:?}"
    );
    if let Some(held) = run.world.driver.unread_counts(&g).await? {
        ensure!(
            held == shown,
            "after reading, Telegram holds {held:?}, not {shown:?}"
        );
    }
    run.passed(
        "after reading them, Telegram and list_chats count the same: nothing was marked read",
    );
    Ok(())
}

/// G's counts once they show the Peer's mention and reaction: one more of
/// each than `before`, or at least one where the world took none (about
/// 20 s at most).
async fn wait_for_counts(
    session: &McpSession,
    g: &str,
    before: Option<UnreadCounts>,
) -> Result<UnreadCounts> {
    let floor = before.map_or(UnreadCounts::default(), |b| b);
    let mut last = UnreadCounts::default();
    for _ in 0..10 {
        last = counts(session, g).await?;
        if last.mentions > floor.mentions && last.reactions > floor.reactions {
            if let Some(b) = before {
                ensure!(
                    last.mentions == b.mentions + 1 && last.reactions == b.reactions + 1,
                    "G went from {b:?} to {last:?}: not one more of each"
                );
            }
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    bail!("G's counts stayed {last:?} (before: {before:?})")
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

async fn unread_page(
    session: &McpSession,
    g: &str,
    unread: &str,
    limit: u32,
    before_id: Option<i64>,
) -> Result<Value> {
    let mut args = json!({ "chat_id": g, "unread": unread, "limit": limit });
    if let Some(id) = before_id {
        args["before_id"] = json!(id);
    }
    session.call("get_messages", args).await
}
