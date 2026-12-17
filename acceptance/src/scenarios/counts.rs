//! `counts` (#168): get_chat_info `counts` says how many messages of each
//! kind G has: the Peer puts a photo, a file and a link there, and exactly
//! those counts go up by one.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::util::stops_everything;
use crate::{
    fixtures::{Fixtures, s22},
    run::{McpSession, Run, Scenario},
    world::{PeerFile, PeerPlace},
};

pub const SCENARIO: Scenario = Scenario {
    id: "counts",
    title: "get_chat_info counts: G's photos, files and links as the harness put them there",
    run: |run| Box::pin(counts_cleaning_up(run)),
};

/// Every kind get_chat_info counts.
const KINDS: [&str; 10] = [
    "photos",
    "videos",
    "files",
    "links",
    "voice",
    "video_notes",
    "gifs",
    "music",
    "polls",
    "pinned",
];

async fn counts_cleaning_up(run: &mut Run) -> Result<()> {
    let mut posted = Vec::new();
    let result = counts(run, &mut posted).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) && !posted.is_empty() {
        let cleaned = run
            .world
            .peer
            .delete_posts(run.world.test_account, PeerPlace::G, &posted)
            .await;
        if result.is_ok() {
            cleaned?;
            run.passed("cleaned up: the Peer's photo, file and link deleted");
        }
    }
    result
}

async fn counts(run: &mut Run, posted: &mut Vec<i32>) -> Result<()> {
    let test_account = run.world.test_account;
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let g = fixtures.g.clone();

    let before = read(&session, &g).await?;
    ensure!(
        KINDS.iter().all(|k| before[*k].is_u64()),
        "counts lack a kind: {before}"
    );
    let without = session
        .call("get_chat_info", json!({ "chat_id": g }))
        .await?;
    ensure!(
        without.get("counts").is_none(),
        "counts without asking: {without}"
    );
    run.passed("get_chat_info: every kind counted with counts: true, none without");

    // The Peer puts one photo, one file and one link in G.
    let peer = &run.world.peer;
    let photo = PeerFile {
        name: "counts.png",
        mime_type: "image/png",
        bytes: s22::png(32, 32),
        photo: true,
    };
    let file = PeerFile {
        name: "counts.txt",
        mime_type: "text/plain",
        bytes: run.mark("counts: a file").into_bytes(),
        photo: false,
    };
    let link = run.mark("counts: see https://core.telegram.org/method/messages.getSearchCounters");
    for id in [
        peer.send_file_to(test_account, PeerPlace::G, &photo)
            .await?,
        peer.send_file_to(test_account, PeerPlace::G, &file).await?,
        peer.post(test_account, PeerPlace::G, &link).await?,
    ]
    .into_iter()
    .flatten()
    {
        posted.push(id);
    }
    if posted.is_empty() {
        // The fake world takes no messages at run time: its G holds text only.
        ensure!(
            KINDS.iter().all(|k| before[*k] == json!(0)),
            "the fake G counts {before}"
        );
        run.passed("the fake G (text only): every count 0");
        return Ok(());
    }
    ensure!(posted.len() == 3, "the world took some of the Peer's posts");

    let raised = ["photos", "files", "links"];
    let after = wait_for(&session, &g, |after| {
        raised.iter().all(|k| count(after, k) > count(&before, k))
    })
    .await?;
    for kind in KINDS {
        let want = count(&before, kind) + u64::from(raised.contains(&kind));
        ensure!(
            count(&after, kind) == want,
            "{kind}: {} before, {} after, not {want}",
            count(&before, kind),
            count(&after, kind)
        );
    }
    run.passed(format!(
        "after the Peer's photo, file and link: photos {}, files {}, links {}, one more each; every other kind as before",
        count(&after, "photos"),
        count(&after, "files"),
        count(&after, "links")
    ));
    Ok(())
}

fn count(counts: &Value, kind: &str) -> u64 {
    counts[kind].as_u64().unwrap_or(0)
}

async fn read(session: &McpSession, g: &str) -> Result<Value> {
    let info = session
        .call("get_chat_info", json!({ "chat_id": g, "counts": true }))
        .await?;
    info.get("counts")
        .cloned()
        .context("no counts with counts: true")
}

/// G's counts once `done` holds for them: Telegram's search index may take a
/// moment (about 20 s at most).
async fn wait_for(session: &McpSession, g: &str, done: impl Fn(&Value) -> bool) -> Result<Value> {
    let mut last = Value::Null;
    for _ in 0..10 {
        last = read(session, g).await?;
        if done(&last) {
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    bail!("G's counts stayed {last}")
}
