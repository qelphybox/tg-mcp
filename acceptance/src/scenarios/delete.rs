//! `delete` (#210): a `write` Grant sends in A and deletes it with
//! `delete_messages`: Telegram no longer holds it and the Peer stops seeing
//! it. Deleting the Peer's message, or one the Test account wrote from
//! another app, is refused as not sent through this server, and then the
//! call deletes nothing. The 48-hour window is a unit test with a clock
//! (`sessions::sent`).

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::json;

use super::util::{messages_from, refused, stops_everything};
use crate::{
    fixtures::Fixtures,
    run::{Run, Scenario},
    world::PeerPlace,
};

pub const SCENARIO: Scenario = Scenario {
    id: "delete",
    title: "delete_messages: what the server sent is gone for the Peer; the Peer's message and one written by hand are refused, all or nothing",
    run: |run| Box::pin(delete_cleaning_up(run)),
};

/// What the run wrote, to delete afterwards.
#[derive(Default)]
struct Undo {
    a: String,
    /// The Test account's messages in A that may still be there.
    sent: Vec<i64>,
    /// The Peer's message in A.
    posted: Option<i32>,
}

async fn delete_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = delete(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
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
        if result.is_ok() {
            ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
            run.passed("cleaned up: the kept message, the one written by hand and the Peer's message deleted");
        }
    }
    result
}

async fn delete(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let peer = run.world.peer_account;
    let writer = run.login(&["write"]).await?;
    let fixtures = Fixtures::resolve(&writer, peer).await?;
    let a = fixtures.a.clone();
    undo.a = a.clone();

    // 1. Send two in A; the Peer sees the first; delete it.
    let gone = run.mark("§delete me");
    let kept = run.mark("§delete keep");
    let mut ids = Vec::new();
    for text in [&gone, &kept] {
        let sent = writer
            .call(
                "send_message",
                json!({ "chat_id": a, "text": text, "format": "plain" }),
            )
            .await?;
        let id = sent["message_id"]
            .as_i64()
            .with_context(|| format!("send_message answered {sent}"))?;
        undo.sent.push(id);
        ids.push(id);
    }
    let (gone_id, kept_id) = (ids[0], ids[1]);
    ensure!(
        sees(run, test_account, &gone, true).await?,
        "the Peer never saw {}",
        run.describe(&gone)
    );
    let deleted = writer
        .call(
            "delete_messages",
            json!({ "chat_id": a, "message_ids": [gone_id] }),
        )
        .await?;
    ensure!(
        deleted == json!({ "chat_id": a, "message_ids": [gone_id], "deleted": 1 }),
        "delete_messages answered {deleted}"
    );
    undo.sent.retain(|id| *id != gone_id);
    ensure!(
        run.world.driver.message(&a, gone_id).await?.is_none(),
        "after delete_messages Telegram still holds {gone_id} in A"
    );
    ensure!(
        !sees(run, test_account, &gone, false).await?,
        "the Peer still sees {} after delete_messages",
        run.describe(&gone)
    );
    run.passed(format!(
        "delete_messages in A: {gone_id} deleted (deleted: 1), gone from Telegram and for the Peer; {kept_id} kept"
    ));

    // 2. The Peer's message is not the server's to delete, and a call with it
    // deletes nothing of the call.
    undo.posted = run
        .world
        .peer
        .post(test_account, PeerPlace::A, &run.mark("§delete not yours"))
        .await?;
    let theirs = *messages_from(&writer, &a, peer, None, 20)
        .await?
        .first()
        .context("no message from the Peer in A")?;
    let msg = refused(
        "deleting the Peer's message with the Test account's",
        writer
            .try_call(
                "delete_messages",
                json!({ "chat_id": a, "message_ids": [kept_id, theirs] }),
            )
            .await?,
        "only messages sent through this server in the last 48 hours can be deleted",
    )?;
    ensure!(msg.contains("nothing was deleted"), "{msg}");
    ensure!(
        run.world.driver.message(&a, kept_id).await?.is_some(),
        "a refused call deleted {kept_id}"
    );
    ensure!(
        run.world.driver.message(&a, theirs).await?.is_some()
            || messages_from(&writer, &a, peer, None, 20)
                .await?
                .contains(&theirs),
        "a refused call deleted the Peer's {theirs}"
    );

    // 3. …nor is a message the Test account wrote from another app.
    let by_hand = run
        .world
        .driver
        .say(&a, &run.mark("§delete by hand"))
        .await?;
    let by_hand_note = match by_hand {
        Some(id) => {
            undo.sent.push(i64::from(id));
            let msg = refused(
                "deleting a message written by hand",
                writer
                    .try_call(
                        "delete_messages",
                        json!({ "chat_id": a, "message_ids": [id] }),
                    )
                    .await?,
                "only messages sent through this server",
            )?;
            ensure!(msg.contains("nothing was deleted"), "{msg}");
            ensure!(
                run.world.driver.message(&a, i64::from(id)).await?.is_some(),
                "a refused call deleted the message written by hand"
            );
            ", and one the Test account wrote from another app"
        }
        None => "",
    };
    run.passed(format!(
        "refusals: the Peer's message{by_hand_note} \"only messages sent through this server in the last 48 hours\", nothing of the call deleted"
    ));
    Ok(())
}

/// Whether the Peer sees `text` from the Test account in A, waiting up to
/// five seconds for it to become `want`.
async fn sees(run: &Run, test_account: i64, text: &str, want: bool) -> Result<bool> {
    let mut seen = !want;
    for _ in 0..10 {
        seen = run
            .world
            .peer
            .received_from_test_account(test_account, text)
            .await?;
        if seen == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(seen)
}
