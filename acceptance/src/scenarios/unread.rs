//! `unread` (#162): the Peer mentions the Test account in G and reacts to
//! its message there; list_chats counts both, get_messages `unread` reads
//! exactly those messages, and reading them leaves them unread.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::{
    fixtures::{Fixtures, G_REACTION},
    run::{McpSession, Run, Scenario},
    world::PeerPlace,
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
    let stops = result.as_ref().err().is_some_and(|e| {
        crate::blocked::find(e).is_some()
            || e.chain()
                .any(|c| c.downcast_ref::<crate::run::Interlock>().is_some())
    });
    if !stops {
        let cleaned = clean_up(run, &undo).await;
        if result.is_ok() {
            cleaned?;
            run.passed("cleaned up: the Peer's mention and the Test account's message deleted");
        }
    }
    result
}

async fn clean_up(run: &Run, undo: &Undo) -> Result<()> {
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
        .react_to(test_account, PeerPlace::G, &said, Some(G_REACTION))
        .await?;
    // The fake world takes neither at run time: it seeds one of each in G.
    let real = undo.mentioned.is_some();
    ensure!(
        real == reacted && real == undo.said.is_some(),
        "the world took some of the Peer's actions and not others"
    );

    // 2. list_chats counts them (Telegram may take a moment to).
    let (mentions, reactions) = wait_for_counts(&session, &g).await?;
    run.passed(format!(
        "list_chats: G has unread_mentions {mentions} and unread_reactions {reactions}"
    ));

    // 3. get_messages `unread` reads exactly those messages.
    let found = unread_page(&session, &g, "mentions").await?;
    ensure!(
        found.len() as u64 == mentions,
        "unread mentions: {} messages for a count of {mentions}",
        found.len()
    );
    if real {
        ensure!(
            found.iter().any(|m| m["text"] == json!(mention)),
            "unread mentions don't include the Peer's mention {}",
            run.describe(&mention)
        );
    }
    let found = unread_page(&session, &g, "reactions").await?;
    ensure!(
        found.len() as u64 == reactions,
        "unread reactions: {} messages for a count of {reactions}",
        found.len()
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
        "get_messages unread: \"mentions\" and \"reactions\" return exactly the counted messages, the Peer's among them",
    );

    // 4. Reading them marked nothing read.
    let after = counts(&session, &g).await?;
    ensure!(
        after == (mentions, reactions),
        "after reading, G counts {after:?}, not {:?}",
        (mentions, reactions)
    );
    run.passed("after reading them, list_chats counts the same: nothing was marked read");
    Ok(())
}

/// G's counts, once both are at least 1: at most about 20 s.
async fn wait_for_counts(session: &McpSession, g: &str) -> Result<(u64, u64)> {
    let mut last = (0, 0);
    for _ in 0..10 {
        last = counts(session, g).await?;
        if last.0 >= 1 && last.1 >= 1 {
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    anyhow::bail!("G's counts stayed {last:?} (unread_mentions, unread_reactions)")
}

/// G's (unread_mentions, unread_reactions) in list_chats, 0 when absent.
async fn counts(session: &McpSession, g: &str) -> Result<(u64, u64)> {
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
            return Ok((n("unread_mentions"), n("unread_reactions")));
        }
        cursor = page["next_cursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    anyhow::bail!("G is not in list_chats")
}

async fn unread_page(session: &McpSession, g: &str, unread: &str) -> Result<Vec<Value>> {
    let page = session
        .call(
            "get_messages",
            json!({ "chat_id": g, "unread": unread, "limit": 100 }),
        )
        .await?;
    Ok(page["messages"].as_array().cloned().unwrap_or_default())
}
