//! `resolve` (#165): find_chats understands what users paste. The Peer's
//! whole `@username` and `t.me/` link find the Peer's private chat; a
//! `t.me/c/` message link into the forum's Releases Topic answers the forum,
//! the Topic and the message, which get_messages `around_id` reads; a public
//! channel the Test account has never joined ([`PUBLIC_CHANNEL`]) is found
//! by `@username` marked `joined: false`, read with get_chat_info and
//! get_messages, a message link into it answers its id, and afterwards it is
//! still not one of the account's chats: nothing was joined.
//!
//! Invite links need a link of a chat the Test account isn't in; the
//! whole-server tests cover them (tests/find_chats.rs). Each run resolves
//! three usernames: `contacts.resolveUsername` has tight flood limits, and a
//! `FLOOD_WAIT` there is BLOCKED, not a failure.

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::util::newest_in_topic;
use crate::{
    fixtures::{Fixtures, PUBLIC_CHANNEL},
    run::{McpSession, Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "resolve",
    title: "find_chats resolves @usernames and t.me links, reads a public channel it never joins",
    run: |run| Box::pin(resolve(run)),
};

/// The chat part of an id the tools hand out (`channel:5~H` → `channel:5`).
fn chat_part(id: &str) -> &str {
    id.split('~').next().unwrap_or(id)
}

async fn find(session: &McpSession, query: &str) -> Result<Value> {
    session
        .call("find_chats", json!({ "query": query }))
        .await
        .with_context(|| format!("find_chats {query}"))
}

/// The one chat find_chats answered for a link.
fn only_chat<'a>(found: &'a Value, query: &str) -> Result<&'a Value> {
    let chats = found["chats"].as_array().context("no chats")?;
    ensure!(
        chats.len() == 1,
        "{query} answered {} chats: {found}",
        chats.len()
    );
    Ok(&chats[0])
}

async fn resolve(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;

    // 1. The Peer, by its whole @username and by its t.me link.
    let peer = session
        .call("get_chat_info", json!({ "chat_id": fixtures.a }))
        .await?;
    let Some(username) = peer["username"].as_str().map(str::to_string) else {
        bail!("the Peer has no @username: give the Peer account one, then run again");
    };
    let found = find(&session, &format!("@{username}")).await?;
    ensure!(
        found["chats"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| chat_part(c["id"].as_str().unwrap_or_default()) == chat_part(&fixtures.a)),
        "@{username} didn't find A: {found}"
    );
    let link = format!("https://t.me/{username}");
    let found = find(&session, &link).await?;
    let chat = only_chat(&found, &link)?;
    ensure!(
        chat_part(chat["id"].as_str().unwrap_or_default()) == chat_part(&fixtures.a),
        "{link} answered {chat}, not A"
    );
    ensure!(
        chat.get("joined").is_none(),
        "a user is never 'not joined': {chat}"
    );
    run.passed(format!(
        "@{username} and t.me/{username}: the Peer's private chat A"
    ));

    // 2. A private message link into the forum's Releases Topic.
    let message = newest_in_topic(&session, &fixtures.forum, fixtures.releases).await?;
    let forum_id: i64 = chat_part(&fixtures.forum)
        .strip_prefix("channel:")
        .context("the forum is no channel")?
        .parse()?;
    let link = format!("https://t.me/c/{forum_id}/{}/{message}", fixtures.releases);
    let found = find(&session, &link).await?;
    let chat = only_chat(&found, &link)?;
    ensure!(
        chat_part(chat["id"].as_str().unwrap_or_default()) == chat_part(&fixtures.forum)
            && chat["message_id"] == json!(message)
            && chat["topic"] == json!(fixtures.releases),
        "{link} answered {chat}"
    );
    read_around(&session, &chat["id"], message).await?;
    run.passed("t.me/c/<forum>/<Releases>/<message>: the forum, its Topic and the message, read with around_id");

    // 3. A public channel the Test account has never joined.
    let query = format!("@{PUBLIC_CHANNEL}");
    let found = find(&session, &query).await?;
    let channel = found["chats"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| {
            c["username"]
                .as_str()
                .is_some_and(|u| u.eq_ignore_ascii_case(PUBLIC_CHANNEL))
        })
        .with_context(|| format!("{query} didn't find the channel: {found}"))?
        .clone();
    ensure!(
        channel["type"] == "channel" && channel["joined"] == false,
        "{query} should be a channel the Test account isn't in (leave it if it joined): {channel}"
    );
    let id = channel["id"].as_str().context("no id")?.to_string();
    let info = session
        .call("get_chat_info", json!({ "chat_id": id }))
        .await?;
    ensure!(info["title"] == channel["title"], "get_chat_info: {info}");
    let page = session
        .call("get_messages", json!({ "chat_id": id, "limit": 3 }))
        .await?;
    let newest = page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_i64())
        .next()
        .with_context(|| format!("get_messages read nothing of @{PUBLIC_CHANNEL}: {page}"))?;
    run.passed(format!(
        "{query}: a channel marked joined: false, read with get_chat_info and get_messages"
    ));

    let link = format!("t.me/{PUBLIC_CHANNEL}/{newest}");
    let found = find(&session, &link).await?;
    let chat = only_chat(&found, &link)?;
    ensure!(
        chat_part(chat["id"].as_str().unwrap_or_default()) == chat_part(&id)
            && chat["message_id"] == json!(newest)
            && chat["joined"] == false,
        "{link} answered {chat}"
    );
    read_around(&session, &chat["id"], newest).await?;
    run.passed(format!(
        "{link}: the channel and the message, read with around_id"
    ));

    // 4. Nothing was joined.
    let listed = session.call("list_chats", json!({ "limit": 100 })).await?;
    ensure!(
        !listed.to_string().contains(chat_part(&id)),
        "@{PUBLIC_CHANNEL} is in list_chats now: it was joined"
    );
    run.passed(format!(
        "@{PUBLIC_CHANNEL} is still not one of the account's chats"
    ));
    Ok(())
}

/// get_messages `around_id` on a found message: it is there, marked `target`.
async fn read_around(session: &McpSession, chat: &Value, message: i64) -> Result<()> {
    let page = session
        .call(
            "get_messages",
            json!({ "chat_id": chat, "around_id": message, "limit": 3 }),
        )
        .await?;
    ensure!(
        page["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["id"] == json!(message) && m["target"] == true),
        "around_id {message} in {chat}: {page}"
    );
    Ok(())
}
