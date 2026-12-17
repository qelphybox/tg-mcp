//! `audience` (#164): one message's audience. The Test account writes in A
//! and G; the Peer reads both and reacts; get_messages `audience_of` shows
//! the Peer as a reader (in A: when, or why Telegram hides it) and as a
//! reactor, and reading it marks nothing read.

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::util::stops_everything;
use crate::{
    fake::{FAKE_AUDIENCE_A, FAKE_AUDIENCE_G},
    fixtures::{Fixtures, G_REACTION},
    run::{McpSession, Run, Scenario},
    world::PeerPlace,
};

pub const SCENARIO: Scenario = Scenario {
    id: "audience",
    title: "One message's audience: who read it and when, who reacted with what",
    run: |run| Box::pin(audience_cleaning_up(run)),
};

/// The Test account's messages the run wrote: chat and id.
#[derive(Default)]
struct Undo(Vec<(String, i32)>);

async fn audience_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = audience(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) && !undo.0.is_empty() {
        let mut cleaned = Ok(());
        for (chat, id) in &undo.0 {
            if let Err(e) = run.world.driver.delete_message(chat, i64::from(*id)).await {
                cleaned = Err(e);
            }
        }
        if result.is_ok() {
            cleaned?;
            run.passed("cleaned up: the Test account's messages in A and G deleted");
        }
    }
    result
}

async fn audience(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let peer_account = run.world.peer_account;
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, peer_account).await?;
    let peer_id = |id: &Value| {
        id.as_str().is_some_and(|s| {
            s == format!("user:{peer_account}") || s.starts_with(&format!("user:{peer_account}~"))
        })
    };

    // 1. The Test account writes in A and G (from another app); the Peer
    // opens both chats and reacts.
    let mut ids = Vec::new();
    for (chat, place, emoji) in [
        (&fixtures.a, PeerPlace::A, "👍"),
        (&fixtures.g, PeerPlace::G, G_REACTION),
    ] {
        let text = run.mark("audience: read me");
        let said = run.world.driver.say(chat, &text).await?;
        if let Some(id) = said {
            undo.0.push((chat.clone(), id));
            run.world.peer.read_place(test_account, place).await?;
            run.world
                .peer
                .react_to(test_account, place, &text, emoji)
                .await?;
        }
        ids.push(said);
    }
    // The fake world takes no messages at run time: its A and G hold
    // seeded audiences.
    let real = ids.iter().all(Option::is_some);
    let (in_a, in_g) = match (ids[0], ids[1]) {
        (Some(a), Some(g)) => (a, g),
        _ => (FAKE_AUDIENCE_A, FAKE_AUDIENCE_G),
    };
    let read_before = (
        run.world.driver.read_state(&fixtures.a, None).await?,
        run.world.driver.read_state(&fixtures.g, None).await?,
    );

    // 2. A: when the Peer read it, or why Telegram doesn't say; the Peer's 👍.
    let a = of(&session, &fixtures.a, in_a).await?;
    match (a.get("read_at"), a["read_unknown"].as_str()) {
        (Some(at), None) => {
            ensure!(
                at.as_str().is_some_and(|d| d.ends_with('Z')),
                "A read_at {at}"
            );
            run.passed(format!("A: the Peer read it at {at}"));
        }
        (None, Some(why @ ("hidden_by_them" | "hidden_by_you"))) => {
            run.passed(format!(
                "A: Telegram hides the read date ({why}), and the answer says so instead of an empty list"
            ));
        }
        _ => anyhow::bail!("A's audience says neither when nor why: {a}"),
    }
    reacted(&a, "👍", &peer_id, "A")?;
    run.passed("A: the Peer reacted 👍, listed with its date");

    // 3. G: the Peer among the readers, with a date; its 👍.
    let g = of(&session, &fixtures.g, in_g).await?;
    let readers = g["read_by"].as_array().cloned().unwrap_or_default();
    ensure!(
        readers
            .iter()
            .any(|r| peer_id(&r["id"]) && r["date"].as_str().is_some_and(|d| d.ends_with('Z'))),
        "G: the Peer is not among the readers: {g}"
    );
    reacted(&g, G_REACTION, &peer_id, "G")?;
    run.passed(format!(
        "G: the Peer among {} reader(s) with a date, and its {G_REACTION}",
        readers.len()
    ));

    // 4. A message of the Peer's has no read receipt of the account's.
    let theirs = super::util::newest_from(&session, &fixtures.a, peer_account, None).await?;
    let theirs = of(&session, &fixtures.a, i32::try_from(theirs)?).await?;
    ensure!(
        theirs["read_unknown"] == "not_own_message",
        "the Peer's message in A: {theirs}"
    );
    run.passed("a message of the Peer's: read_unknown not_own_message");

    // 5. Nothing was marked read on the Test account's side.
    let read_after = (
        run.world.driver.read_state(&fixtures.a, None).await?,
        run.world.driver.read_state(&fixtures.g, None).await?,
    );
    ensure!(
        read_after == read_before,
        "reading the audience moved the read marks of A and G from {read_before:?} to {read_after:?}"
    );
    run.passed(if real {
        "A's and G's read marks and unread counts are where they were: reading the audience marked nothing read"
    } else {
        "the fake keeps no read marks but the server's own mark_read: none was made"
    });
    Ok(())
}

async fn of(session: &McpSession, chat: &str, id: i32) -> Result<Value> {
    let page = session
        .call(
            "get_messages",
            json!({ "chat_id": chat, "audience_of": id }),
        )
        .await?;
    ensure!(
        page["messages"][0]["id"] == json!(id) && page["messages"][0]["target"] == true,
        "audience_of {id}: the page doesn't hold the message: {page}"
    );
    Ok(page["audience"].clone())
}

fn reacted(
    audience: &Value,
    emoji: &str,
    peer: &dyn Fn(&Value) -> bool,
    where_: &str,
) -> Result<()> {
    ensure!(
        audience["reactions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| peer(&r["id"]) && r["emoji"] == json!(emoji) && r["date"].is_string()),
        "{where_}: the Peer's {emoji} is not among the reactions: {audience}"
    );
    Ok(())
}
