//! `public-posts` (#167): search_messages with `public: true` searches posts
//! of public channels across Telegram. A search for [`PUBLIC_HASHTAG`] has
//! hits, all in channels, each carrying the hashtag; a hit in a channel the
//! Test account isn't in is marked `chat.joined: false` and reads with
//! get_messages `around_id`; `public` with `chat_id` is invalid params.
//!
//! One public search per run: Telegram allows only a few free ones a day.
//! When they are used up the server refuses (it never pays Stars), and the
//! run is BLOCKED, not failed.

use anyhow::{Context, Result, ensure};
use serde_json::json;

use super::util::refused;
use crate::{
    blocked::Blocked,
    fixtures::{Fixtures, PUBLIC_HASHTAG},
    run::{Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "public-posts",
    title: "search_messages public: true finds public channel posts by hashtag, never paying",
    run: |run| Box::pin(public_posts(run)),
};

async fn public_posts(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;

    // Refused before Telegram is asked: no quota spent.
    refused(
        "search_messages",
        session
            .try_call(
                "search_messages",
                json!({ "query": PUBLIC_HASHTAG, "public": true, "chat_id": fixtures.a }),
            )
            .await?,
        "chat_id doesn't combine with public",
    )?;
    run.passed("public with chat_id: invalid params, nothing searched");

    let page = match session
        .try_call(
            "search_messages",
            json!({ "query": PUBLIC_HASHTAG, "public": true, "limit": 20 }),
        )
        .await?
    {
        Ok(page) => page,
        Err(message) if message.contains("free public post searches") => {
            return Err(Blocked::new(format!(
                "Telegram's free public post searches are used up: {message}"
            ))
            .into());
        }
        Err(message) => anyhow::bail!("the public search failed: {message}"),
    };
    let hits = page["hits"].as_array().context("no hits array")?;
    ensure!(!hits.is_empty(), "{PUBLIC_HASHTAG}: no hits");
    let tag = PUBLIC_HASHTAG.to_lowercase();
    for hit in hits {
        ensure!(
            hit["chat"]["type"] == "channel",
            "a hit not in a channel: {hit}"
        );
        let snippet = hit["snippet"].as_str().unwrap_or_default().to_lowercase();
        ensure!(
            snippet.contains(&tag) || snippet.is_empty() || snippet.len() >= 290,
            "a hit without {PUBLIC_HASHTAG}: {hit}"
        );
    }
    run.passed(format!(
        "{PUBLIC_HASHTAG} public: {} hits, all in channels",
        hits.len()
    ));

    let stranger = hits
        .iter()
        .find(|h| h["chat"]["joined"] == false)
        .with_context(|| format!("no hit in a channel the Test account isn't in: {page}"))?;
    let around = session
        .call(
            "get_messages",
            json!({ "chat_id": stranger["chat"]["id"], "around_id": stranger["id"], "limit": 3 }),
        )
        .await?;
    ensure!(
        around["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["id"] == stranger["id"] && m["target"] == true),
        "around_id on a public hit: {around}"
    );
    run.passed("a hit in a channel not joined: chat.joined false, read with around_id");
    Ok(())
}
