//! `similar` (#171): get_chat_info `similar: true` on [`PUBLIC_CHANNEL`], a
//! public channel the Test account never joined, lists at least one similar
//! channel Telegram recommends (channels only, each once, at most 20, with
//! `joined` flags), one of them reads with get_chat_info, and on a group (G)
//! `similar` is invalid params.

use anyhow::{Context, Result, ensure};
use serde_json::json;

use super::util::refused;
use crate::{
    fixtures::{Fixtures, PUBLIC_CHANNEL},
    run::{Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "similar",
    title: "get_chat_info similar: true lists a public channel's similar channels; other chats refuse it",
    run: |run| Box::pin(similar(run)),
};

async fn similar(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;

    let found = session
        .call(
            "find_chats",
            json!({ "query": format!("@{PUBLIC_CHANNEL}") }),
        )
        .await?;
    let channel = found["chats"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["type"] == "channel")
        .with_context(|| format!("@{PUBLIC_CHANNEL} not found: {found}"))?
        .clone();

    let info = session
        .call(
            "get_chat_info",
            json!({ "chat_id": channel["id"], "similar": true }),
        )
        .await?;
    let similar = info["similar"].as_array().context("no similar list")?;
    ensure!(
        !similar.is_empty(),
        "@{PUBLIC_CHANNEL} has no similar channels: {info}"
    );
    ensure!(
        similar.len() <= 20,
        "{} similar over the cap",
        similar.len()
    );
    let mut ids: Vec<&str> = similar.iter().filter_map(|c| c["id"].as_str()).collect();
    ensure!(
        ids.len() == similar.len(),
        "a similar channel without an id: {info}"
    );
    ids.sort_unstable();
    ids.dedup();
    ensure!(
        ids.len() == similar.len(),
        "a similar channel repeats: {info}"
    );
    for chat in similar {
        ensure!(chat["type"] == "channel", "not a channel: {chat}");
        ensure!(
            chat.get("joined").is_none() || chat["joined"] == false,
            "joined is only ever false: {chat}"
        );
    }
    let not_joined = similar.iter().filter(|c| c["joined"] == false).count();
    run.passed(format!(
        "@{PUBLIC_CHANNEL} similar: {} channels, each once, {not_joined} marked joined: false",
        similar.len()
    ));

    let first = &similar[0];
    let details = session
        .call("get_chat_info", json!({ "chat_id": first["id"] }))
        .await?;
    ensure!(details["title"] == first["title"], "{details}");
    run.passed("a similar channel reads with get_chat_info");

    refused(
        "get_chat_info",
        session
            .try_call(
                "get_chat_info",
                json!({ "chat_id": fixtures.g, "similar": true }),
            )
            .await?,
        "similar is only for channels and bots",
    )?;
    run.passed("similar on the group G: invalid params");
    Ok(())
}
