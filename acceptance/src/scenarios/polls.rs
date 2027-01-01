//! `polls` (#211): a `write` Grant sends a poll in G and the Peer sees it;
//! the Peer votes, the Test account votes with `vote`, get_messages shows
//! its vote `chosen`, and it retracts it. A quiz the Peer sent is refused
//! (its answer is final), and nothing is voted. The poll is then deleted
//! with `delete_messages`, as anything the server sent can be.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::{refused, stops_everything};
use crate::{
    fixtures::Fixtures,
    run::{McpSession, Run, Scenario},
    world::{PeerPlace, SeenPoll},
};

pub const SCENARIO: Scenario = Scenario {
    id: "polls",
    title: "send_poll in G seen by the Peer; vote, get_messages shows it chosen, retract; a quiz is refused; delete_messages removes the poll",
    run: |run| Box::pin(polls_cleaning_up(run)),
};

const OPTIONS: [&str; 3] = ["Here", "There", "Nowhere"];

/// What the run wrote, to delete afterwards.
#[derive(Default)]
struct Undo {
    g: String,
    /// The poll, if it is still there.
    poll: Option<i64>,
    /// The Peer's quiz, its id.
    quiz: Option<i32>,
}

async fn polls_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = polls(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let mut notes = Vec::new();
        if let Some(id) = undo.poll
            && let Err(e) = run.world.driver.delete_message(&undo.g, id).await
        {
            notes.push(format!("deleting the poll {id}: {e:#}"));
        }
        if let Some(id) = undo.quiz
            && let Err(e) = run
                .world
                .peer
                .delete_posts(run.world.test_account, PeerPlace::G, &[id])
                .await
        {
            notes.push(format!("deleting the Peer's quiz: {e:#}"));
        }
        if result.is_ok() {
            ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
            if undo.quiz.is_some() {
                run.passed("cleaned up: the Peer's quiz deleted");
            }
        }
    }
    result
}

async fn polls(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let peer = run.world.peer_account;
    let writer = run.login(&["write"]).await?;
    let fixtures = Fixtures::resolve(&writer, peer).await?;
    let g = fixtures.g.clone();
    undo.g = g.clone();

    // 1. Send a poll in G; Telegram holds it as asked, the Peer sees it.
    let question = run.mark("§poll where");
    let sent = writer
        .call(
            "send_poll",
            json!({ "chat_id": g, "question": question, "options": OPTIONS }),
        )
        .await?;
    ensure!(sent["status"] == "sent", "send_poll answered {sent}");
    let id = sent["message_id"]
        .as_i64()
        .with_context(|| format!("send_poll answered {sent}"))?;
    undo.poll = Some(id);
    let held = run
        .world
        .driver
        .poll(&g, id)
        .await?
        .with_context(|| format!("Telegram holds no poll {id} in G"))?;
    ensure!(
        held == SeenPoll {
            question: question.clone(),
            options: OPTIONS.map(String::from).to_vec(),
            multiple: false,
            anonymous: true,
            quiz: false,
            chosen: Vec::new(),
        },
        "Telegram holds {held:?}"
    );
    // The fake world takes no messages at run time: the Peer sees none.
    let real = run.world.name == "real";
    let mut seen = None;
    for _ in 0..10 {
        seen = run
            .world
            .peer
            .find_poll(test_account, PeerPlace::G, &question)
            .await?;
        if seen.is_some() || !real {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let peer_sees = match &seen {
        Some((peer_id, poll)) => {
            ensure!(
                poll.options == held.options && !poll.quiz,
                "the Peer sees {poll:?}"
            );
            // 2. The Peer votes for the second option.
            run.world
                .peer
                .vote_in(test_account, PeerPlace::G, *peer_id, 1)
                .await?;
            "; the Peer sees it and votes for option 1"
        }
        None if real => {
            anyhow::bail!("the Peer never saw the poll in G")
        }
        None => "",
    };
    run.passed(format!(
        "send_poll in G: {id} holds the question and 3 options, single choice, anonymous{peer_sees}"
    ));

    // 3. Vote, see it chosen, retract.
    let voted = writer
        .call(
            "vote",
            json!({ "chat_id": g, "message_id": id, "options": [0] }),
        )
        .await?;
    ensure!(
        voted == json!({ "status": "voted", "chat_id": g, "message_id": id, "options": [0] }),
        "vote answered {voted}"
    );
    let chosen = run.world.driver.poll(&g, id).await?.map(|p| p.chosen);
    ensure!(
        chosen == Some(vec![0]),
        "after the vote Telegram shows {chosen:?} chosen"
    );
    let shown = if seen.is_some() {
        let media = poll_in_messages(&writer, &g, id).await?;
        ensure!(
            media["options"][0]["chosen"] == true && media["options"][1]["chosen"] != true,
            "get_messages shows the poll as {media}"
        );
        ensure!(
            media["total_voters"] == 2,
            "get_messages counts {} voters, not 2",
            media["total_voters"]
        );
        ", get_messages shows option 0 chosen and 2 voters"
    } else {
        ""
    };
    let retracted = writer
        .call(
            "vote",
            json!({ "chat_id": g, "message_id": id, "options": [] }),
        )
        .await?;
    ensure!(
        retracted["status"] == "retracted",
        "retracting answered {retracted}"
    );
    let chosen = run.world.driver.poll(&g, id).await?.map(|p| p.chosen);
    ensure!(
        chosen == Some(Vec::new()),
        "after retracting Telegram shows {chosen:?} chosen"
    );
    run.passed(format!(
        "vote [0]: Telegram shows option 0 chosen{shown}; vote []: retracted, nothing chosen"
    ));

    // 4. A quiz the Peer sent is never answered.
    let quiz_question = run.mark("§poll quiz");
    undo.quiz = run
        .world
        .peer
        .post_quiz(test_account, PeerPlace::G, &quiz_question)
        .await?;
    if undo.quiz.is_some() {
        let quiz = wait_for_poll(&writer, &g, &quiz_question).await?;
        let msg = refused(
            "voting in the Peer's quiz",
            writer
                .try_call(
                    "vote",
                    json!({ "chat_id": g, "message_id": quiz, "options": [0] }),
                )
                .await?,
            "is a quiz",
        )?;
        ensure!(msg.contains("nothing was voted"), "{msg}");
        let chosen = run.world.driver.poll(&g, quiz).await?.map(|p| p.chosen);
        ensure!(
            chosen == Some(Vec::new()),
            "a refused vote left {chosen:?} chosen in the quiz"
        );
        run.passed("vote in the Peer's quiz: refused (\"is a quiz\"), nothing was voted");
    }

    // 5. The poll is the server's to delete.
    let deleted = writer
        .call(
            "delete_messages",
            json!({ "chat_id": g, "message_ids": [id] }),
        )
        .await?;
    ensure!(
        deleted["deleted"] == 1,
        "delete_messages answered {deleted}"
    );
    undo.poll = None;
    ensure!(
        run.world.driver.poll(&g, id).await?.is_none(),
        "after delete_messages Telegram still holds the poll {id}"
    );
    run.passed("delete_messages: the poll is gone");
    Ok(())
}

/// The `media` of message `id` in get_messages of `chat`.
async fn poll_in_messages(writer: &McpSession, chat: &str, id: i64) -> Result<Value> {
    let page = writer
        .call("get_messages", json!({ "chat_id": chat, "limit": 20 }))
        .await?;
    page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["id"] == id)
        .map(|m| m["media"].clone())
        .with_context(|| format!("get_messages of G has no message {id}"))
}

/// The id, as the Test account sees it, of the newest message of `chat`
/// whose poll asks `question`, within five seconds.
async fn wait_for_poll(writer: &McpSession, chat: &str, question: &str) -> Result<i64> {
    for _ in 0..10 {
        let page = writer
            .call("get_messages", json!({ "chat_id": chat, "limit": 20 }))
            .await?;
        if let Some(id) = page["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["media"]["question"] == question)
            .and_then(|m| m["id"].as_i64())
        {
            return Ok(id);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    anyhow::bail!("get_messages of G never showed the Peer's quiz")
}
