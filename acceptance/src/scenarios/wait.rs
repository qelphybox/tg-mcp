//! `wait`: get_messages waits for newer messages (#175). With a `read`
//! Grant, the Test account calls get_messages `after_id` = A's newest
//! message, `wait` 20, and the Peer writes into A a few seconds later: the
//! call returns that message well under 20 s. Called again from it, with
//! nobody writing, it returns an empty page after about 20 s whose
//! `next_after_id` is the same cursor. The run's own checks then find no
//! text of it in the server's logs.
//!
//! The Fake world takes no messages at run time: there the first call is
//! the empty one.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::latest;
use crate::{
    fixtures::Fixtures,
    run::{McpSession, Run, Scenario},
    world::PeerPlace,
};

pub const SCENARIO: Scenario = Scenario {
    id: "wait",
    title: "get_messages wait: a Peer's message ends the wait at once; nobody writing, an empty page after the wait, same cursor",
    run: |run| Box::pin(wait_cleaning_up(run)),
};

/// The wait asked for, in seconds.
const WAIT_S: u64 = 20;

/// [`wait`], then the Peer's message deleted.
async fn wait_cleaning_up(run: &mut Run) -> Result<()> {
    let mut posted = None;
    let result = wait(run, &mut posted).await;
    if let Some(id) = posted {
        let deleted = run
            .world
            .peer
            .delete_posts(run.world.test_account, PeerPlace::A, &[id])
            .await;
        if result.is_ok() {
            deleted.context("deleting the Peer's message")?;
            run.passed("cleaned up: the Peer's message deleted");
        }
    }
    result
}

/// get_messages in `a` after `after_id`, waiting [`WAIT_S`]: its page and
/// how long the call took.
async fn waiting(session: &McpSession, a: &str, after_id: i64) -> Result<(Value, Duration)> {
    let started = Instant::now();
    let page = session
        .call(
            "get_messages",
            json!({ "chat_id": a, "after_id": after_id, "wait": WAIT_S }),
        )
        .await?;
    Ok((page, started.elapsed()))
}

/// The page timed out empty: no message, the same cursor, `waited` = the wait.
fn timed_out(page: &Value, after_id: i64, took: Duration) -> Result<()> {
    ensure!(
        page["messages"].as_array().is_some_and(Vec::is_empty),
        "expected an empty page, got {page}"
    );
    ensure!(
        page["next_after_id"] == after_id,
        "next_after_id is {}, not the cursor {after_id}",
        page["next_after_id"]
    );
    ensure!(page["waited"] == WAIT_S, "waited is {}", page["waited"]);
    ensure!(
        (Duration::from_secs(WAIT_S - 1)..Duration::from_secs(WAIT_S + 5)).contains(&took),
        "the call took {took:?}"
    );
    Ok(())
}

/// The two waits; `posted` is the Peer's message, for the clean-up.
async fn wait(run: &mut Run, posted: &mut Option<i32>) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let a = fixtures.a.clone();
    let newest = *latest(&session, &a, 1)
        .await?
        .first()
        .context("A has no message")?;

    // 1. The Peer writes while the call waits.
    let text = run.mark("§wait the answer");
    let (waited, post) = tokio::join!(waiting(&session, &a, newest), async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        run.world
            .peer
            .post(run.world.test_account, PeerPlace::A, &text)
            .await
    });
    *posted = post?;
    let (page, took) = waited?;
    if posted.is_none() {
        // The Fake world: nobody wrote.
        timed_out(&page, newest, took)?;
        run.passed("Fake world: nobody writes; an empty page after the wait, next_after_id = the cursor, waited 20");
        return Ok(());
    }
    let messages = page["messages"].as_array().context("no messages")?;
    let answer = messages
        .iter()
        .find(|m| m["text"] == text.as_str())
        .with_context(|| format!("the Peer's message is not in {page}"))?;
    ensure!(
        took < Duration::from_secs(WAIT_S / 2),
        "the call took {took:?} to return the Peer's message"
    );
    ensure!(
        answer["outgoing"] != true,
        "the Peer's message is marked outgoing"
    );
    let answered = answer["id"].as_i64().context("no id")?;
    run.passed(format!(
        "the Peer's message, written 3 s into a 20 s wait, returned after {:.1} s",
        took.as_secs_f64()
    ));

    // 2. Nobody writes: an empty page after the wait, the same cursor.
    let (page, took) = waiting(&session, &a, answered).await?;
    timed_out(&page, answered, took)?;
    run.passed(format!(
        "nobody writing, an empty page after {:.1} s with next_after_id = the cursor and waited 20",
        took.as_secs_f64()
    ));
    Ok(())
}
