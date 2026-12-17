//! `saved` (#163): Saved Messages read like a forum's Topics. The Driver
//! saves the Peer's message from A to Saved Messages; get_chat_info lists A
//! among its saved dialogs and get_messages `saved_from` reads it; on any
//! other chat `saved_from` is an error.
//!
//! It writes one message to Saved Messages and deletes it again: the run's
//! lease there is a Draft, which neither touches (scenarios.md).

use anyhow::{Context, Result, ensure};
use serde_json::json;

use super::util::{refused, stops_everything};
use crate::{
    fixtures::{A_HELLO, Fixtures},
    run::{Run, Scenario},
    world::PeerPlace,
};

pub const SCENARIO: Scenario = Scenario {
    id: "saved",
    title: "Saved Messages as Topics: its saved dialogs listed, one read with saved_from",
    run: |run| Box::pin(saved_cleaning_up(run)),
};

/// What the run wrote, to delete afterwards.
#[derive(Default)]
struct Undo {
    saved: String,
    /// The copy in Saved Messages (the Test account's id).
    copy: Option<i32>,
    /// The Peer's message in A (its id).
    posted: Option<i32>,
}

async fn saved_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = saved(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let cleaned = async {
            if let Some(id) = undo.copy {
                run.world
                    .driver
                    .delete_message(&undo.saved, i64::from(id))
                    .await?;
            }
            if let Some(id) = undo.posted {
                run.world
                    .peer
                    .delete_posts(run.world.test_account, PeerPlace::A, &[id])
                    .await?;
            }
            anyhow::Ok(())
        }
        .await;
        if result.is_ok() {
            cleaned?;
            run.passed("cleaned up: the copy in Saved Messages and the Peer's message deleted");
        }
    }
    result
}

async fn saved(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    undo.saved = fixtures.saved.clone();

    // 1. The Peer writes in A; the phone forwards it to Saved Messages.
    let text = run.mark("saved: keep this");
    undo.posted = run
        .world
        .peer
        .post(test_account, PeerPlace::A, &text)
        .await?;
    undo.copy = match undo.posted {
        Some(_) => run.world.driver.save_to_saved(&fixtures.a, &text).await?,
        None => None,
    };
    // The fake world takes no messages at run time: its Saved Messages
    // holds the Peer's fixture message from A.
    let real = undo.copy.is_some();
    let text = if real { text } else { A_HELLO.to_string() };

    if let Some(copy) = undo.copy {
        let filed = run.world.driver.saved_peer_of(copy).await?;
        ensure!(
            filed.is_none_or(|peer| peer == run.world.peer_account),
            "Telegram files the copy under {filed:?}, not A"
        );
        run.passed(
            "the Driver forwarded the Peer's message to Saved Messages; Telegram files it under A",
        );
    }

    // 2. get_chat_info on Saved Messages lists A, most recent first.
    let info = session
        .call("get_chat_info", json!({ "chat_id": fixtures.saved }))
        .await?;
    let dialogs = info["saved_dialogs"]
        .as_array()
        .with_context(|| format!("Saved Messages has no saved_dialogs: {info}"))?;
    let first = dialogs.first().context("no saved dialogs")?;
    ensure!(
        first["chat_id"] == json!(fixtures.a)
            && first["last_message_date"]
                .as_str()
                .is_some_and(|d| d.ends_with('Z')),
        "the newest saved dialog is {first}, not A"
    );
    run.passed(format!(
        "get_chat_info on Saved Messages: {} saved dialogs, A the most recent",
        dialogs.len()
    ));

    // 3. saved_from reads it.
    let page = session
        .call(
            "get_messages",
            json!({ "chat_id": fixtures.saved, "saved_from": fixtures.a, "limit": 5 }),
        )
        .await?;
    let newest = &page["messages"][0];
    ensure!(
        newest["text"] == json!(text),
        "saved_from A: the newest message is {}, not {}",
        newest["text"],
        run.describe(&text)
    );
    if let Some(copy) = undo.copy {
        ensure!(
            newest["id"] == json!(copy),
            "saved_from A: the newest is {}, not the copy {copy}",
            newest["id"]
        );
    }
    run.passed("get_messages saved_from A: the saved message, newest first");

    // 4. saved_from on another chat is an error.
    refused(
        "saved_from on A",
        session
            .try_call(
                "get_messages",
                json!({ "chat_id": fixtures.a, "saved_from": fixtures.a }),
            )
            .await?,
        "saved_from only reads Saved Messages",
    )?;
    run.passed("saved_from on any other chat: an error saying it reads Saved Messages only");
    Ok(())
}
