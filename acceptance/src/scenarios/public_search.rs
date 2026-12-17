//! `public-search` (#166): find_chats with `public: true` lists Telegram's
//! global matches after the account's own. A search for
//! [`PUBLIC_CHANNEL`], a public channel the Test account has never joined,
//! lists it marked `joined: false`; the same search without `public` doesn't;
//! the channel reads with get_messages, and afterwards it is still not one of
//! the account's chats.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::{
    fixtures::PUBLIC_CHANNEL,
    run::{Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "public-search",
    title: "find_chats public: true lists public channels the account isn't in, marked not joined",
    run: |run| Box::pin(public_search(run)),
};

fn the_channel(found: &Value) -> Option<&Value> {
    found["chats"].as_array()?.iter().find(|c| {
        c["username"]
            .as_str()
            .is_some_and(|u| u.eq_ignore_ascii_case(PUBLIC_CHANNEL))
    })
}

async fn public_search(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;

    let own = session
        .call("find_chats", json!({ "query": PUBLIC_CHANNEL }))
        .await?;
    ensure!(
        the_channel(&own).is_none(),
        "without public, {PUBLIC_CHANNEL} was found: is the Test account in it? {own}"
    );
    run.passed(format!("{PUBLIC_CHANNEL} without public: not listed"));

    let found = session
        .call(
            "find_chats",
            json!({ "query": PUBLIC_CHANNEL, "public": true, "limit": 30 }),
        )
        .await?;
    let channel = the_channel(&found)
        .with_context(|| format!("public: true didn't list @{PUBLIC_CHANNEL}: {found}"))?
        .clone();
    ensure!(
        channel["type"] == "channel" && channel["joined"] == false,
        "@{PUBLIC_CHANNEL} should be a channel marked joined: false: {channel}"
    );
    let chats = found["chats"].as_array().map_or(0, Vec::len);
    ensure!(chats <= 30, "{chats} chats over the cap");
    let own_ids: Vec<&Value> = own["chats"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| &c["id"])
        .collect();
    let listed: Vec<&Value> = found["chats"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| &c["id"])
        .collect();
    ensure!(
        listed.starts_with(&own_ids[..own_ids.len().min(listed.len())]),
        "the account's own matches don't come first: {own} then {found}"
    );
    run.passed(format!(
        "{PUBLIC_CHANNEL} with public: true: own matches first, then @{PUBLIC_CHANNEL} marked joined: false"
    ));

    let id = channel["id"].as_str().context("no id")?;
    let page = session
        .call("get_messages", json!({ "chat_id": id, "limit": 2 }))
        .await?;
    ensure!(
        page["messages"].as_array().is_some_and(|m| !m.is_empty()),
        "get_messages read nothing of @{PUBLIC_CHANNEL}: {page}"
    );
    let chat = id.split('~').next().unwrap_or(id);
    let listed = session.call("list_chats", json!({ "limit": 100 })).await?;
    ensure!(
        !listed.to_string().contains(chat),
        "@{PUBLIC_CHANNEL} is in list_chats now: it was joined"
    );
    run.passed(format!(
        "@{PUBLIC_CHANNEL} reads with get_messages and is still not one of the account's chats"
    ));
    Ok(())
}
