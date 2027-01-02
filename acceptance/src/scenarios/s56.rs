//! `s56`: acceptance §56, send_message, with §57 step 1 (who lists the write
//! tools and what they are told) and §58's "sent at once". A message goes out
//! at once, formatted as Telegram holds it, to any chat it can name (no list
//! of ours, ADR-0010), never the same text twice within a minute (across
//! Grants too), into the right forum Topic, and is never split.
//!
//! The Send cap (§56 step 8) is not here: functional runs raise it (ADR-0009),
//! and `cargo test --lib limits::` covers it at the defaults.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::{description, newest_in_topic, refused, stops_everything};
use crate::{
    fixtures::Fixtures,
    run::{McpSession, Run, Scenario},
    world::{EntityKind, SeenMessage},
};

pub const SCENARIO: Scenario = Scenario {
    id: "s56",
    title: "send_message: at once, formatted, in any chat, once a minute per text, in Topics, never split",
    run: |run| Box::pin(s56_cleaning_up(run)),
};

/// The tools a `write` Grant has and a read Grant doesn't list.
const SEND_TOOLS: [&str; 4] = ["send_message", "react", "mark_read", "save_draft"];

/// What a `write` Grant is told it can do (§56 step 1).
const SEND_INSTRUCTIONS: &str = "you can read chats, messages and media, and, in any of the user's chats, send messages, polls and files the user uploaded (upload_file, then send_media; try dry_run first), vote in polls, edit the user's own messages, react to and pin messages, mark chats (and their mentions and reactions) as read and write Drafts";

/// The Markdown of §56 step 2.
const FORMATTED: &str = "**§56** check: _at once_, see [the spec](https://modelcontextprotocol.io)";

/// The keys send_message's answer may have: no `confirm_url`, nothing pending.
const ANSWER_KEYS: [&str; 6] = [
    "status",
    "chat_id",
    "message_id",
    "date",
    "topic",
    "reply_to",
];

/// The messages the run sent, deleted at the end unless a Human check needs one.
struct Sent {
    messages: Vec<(String, i64)>,
}

async fn s56_cleaning_up(run: &mut Run) -> Result<()> {
    let mut sent = Sent {
        messages: Vec::new(),
    };
    let result = s56(run, &mut sent).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let mut notes = Vec::new();
        for (chat, id) in &sent.messages {
            if let Err(e) = run.world.driver.delete_message(chat, *id).await {
                notes.push(format!("deleting message {id}: {e:#}"));
            }
        }
        if result.is_ok() {
            ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
            run.passed("deleted the run's messages, except the formatted one in A (Human check)");
        }
    }
    result
}

async fn s56(run: &mut Run, sent: &mut Sent) -> Result<()> {
    // 1. Only a `write` Grant has the write tools, and is told how they work.
    let reader = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&reader, run.world.peer_account).await?;
    let tools = reader.tools().await?;
    ensure!(
        !tools.iter().any(|t| SEND_TOOLS.contains(&t.as_str())),
        "a read Grant lists {tools:?}"
    );
    let told = instructions(&reader)?;
    ensure!(
        told.contains("Read-only access") && !told.contains("send messages"),
        "a read Grant is told: {told}"
    );
    run.passed(
        "a read Grant lists none of send_message, react, mark_read, save_draft, and is told it is read-only",
    );

    let sender = run.login(&["write"]).await?;
    ensure!(
        sender.grant.scope == "read write",
        "Consent granted `{}`",
        sender.grant.scope
    );
    let listed = sender.tool_list().await?;
    for tool in SEND_TOOLS {
        description(&listed, tool)?;
    }
    let told = instructions(&sender)?;
    ensure!(
        told.contains(SEND_INSTRUCTIONS) && !told.to_lowercase().contains("confirm"),
        "a write Grant is told: {told}"
    );
    let send = description(&listed, "send_message")?;
    ensure!(
        send.starts_with("Send a message as the user: `text` into one chat (")
            && send.contains("It is sent at once; delete_messages can delete it for everyone within 48 hours, and edit_message changes its text."),
        "send_message's description: {send}"
    );
    let react = description(&listed, "react")?;
    ensure!(
        react.starts_with(
            "React to a message as the user: set the account's reaction on message `message_id`"
        ),
        "react's description: {react}"
    );
    let mark_read = description(&listed, "mark_read")?;
    ensure!(
        mark_read.starts_with("Mark a chat as read as the user"),
        "mark_read's description: {mark_read}"
    );
    run.passed("a write Grant lists send_message, react, mark_read and save_draft; its instructions and their descriptions say what they do, nothing about confirming");

    // 2. Sent at once, formatted; plain stays as typed.
    let a = fixtures.a.clone();
    let text = run.mark(FORMATTED);
    let answer = sender
        .call("send_message", json!({ "chat_id": a, "text": text }))
        .await?;
    let id = sent_id(&answer, &a)?;
    sent.messages.push((a.clone(), id));
    let seen = held(run, &a, id).await?;
    check_formatted(&seen)?;
    ensure!(
        peer_got(run, &seen.text).await?,
        "the Peer never got message {id}"
    );
    run.passed("sent at once (status sent, a UTC date, no confirm_url); Telegram holds §56 bold, at once italic, the spec a link; the Peer got it");
    run.human(
        "Chat A (the Peer) on the phone: is the latest \"§56 check\" message there once, with **§56** bold, _at once_ italic and \"the spec\" a link to modelcontextprotocol.io?",
        "yes (then delete it)",
    );

    let plain = run.mark("**§56** stays as typed");
    let answer = sender
        .call(
            "send_message",
            json!({ "chat_id": a, "text": plain, "format": "plain" }),
        )
        .await?;
    let id = sent_id(&answer, &a)?;
    sent.messages.push((a.clone(), id));
    let seen = held(run, &a, id).await?;
    ensure!(
        seen.text == plain && seen.entities.is_empty(),
        "format plain: Telegram holds {} with {} entities",
        run.describe(&seen.text),
        seen.entities.len()
    );
    run.passed("format plain: the asterisks stay as typed, no formatting");

    // 4. Any chat it can name: B was chosen nowhere, and takes the message.
    let b = fixtures.b.clone();
    let to_b = run.mark("§56 to B too");
    let answer = sender
        .call(
            "send_message",
            json!({ "chat_id": b, "text": to_b, "format": "plain" }),
        )
        .await?;
    let id = sent_id(&answer, &b)?;
    sent.messages.push((b.clone(), id));
    let seen = held(run, &b, id).await?;
    ensure!(
        seen.text == to_b,
        "Telegram holds {} in B",
        run.describe(&seen.text)
    );
    run.passed(
        "B, a group with the Peer chosen nowhere: sent, as Telegram holds it (no list of ours)",
    );

    // 5. The same text twice within a minute is sent once, across Grants too.
    let dup = run.mark("§56 dup");
    let args = json!({ "chat_id": a, "text": dup, "format": "plain" });
    let first = sent_id(&sender.call("send_message", args.clone()).await?, &a)?;
    sent.messages.push((a.clone(), first));
    let again = refused(
        "the same send again",
        sender.try_call("send_message", args.clone()).await?,
        &format!("already sent: message {first} in "),
    )?;
    let wait = seconds_after(&again).context("the duplicate error names no wait")?;
    let other = run.login(&["write"]).await?;
    refused(
        "the same text through another Grant",
        other.try_call("send_message", args.clone()).await?,
        &format!("already sent: message {first} in "),
    )?;
    run.passed("the same text to A again, from the same Grant and from another one: \"already sent: message N\", nothing sent");
    if run.world.name == "fake" {
        // A minute of waiting proves nothing the fake could show better:
        // `cargo test --lib recent_sends::` covers the guard's expiry.
        return finish(run, sent, &fixtures, &reader, &sender).await;
    }
    tokio::time::sleep(Duration::from_secs(wait.min(65) + 1)).await;
    let second = sent_id(&sender.call("send_message", args).await?, &a)?;
    sent.messages.push((a.clone(), second));
    ensure!(second != first, "the repeat after the wait reused {first}");
    run.passed(format!(
        "after the {wait} s the error named, the same text is sent again (a second copy)"
    ));
    finish(run, sent, &fixtures, &reader, &sender).await
}

/// Steps 6 and 7: the forum's Topics and the length.
async fn finish(
    run: &mut Run,
    sent: &mut Sent,
    fixtures: &Fixtures,
    reader: &McpSession,
    sender: &McpSession,
) -> Result<()> {
    let a = fixtures.a.clone();

    // 6. A forum Topic.
    let forum = fixtures.forum.clone();
    let releases = fixtures.releases;
    let m = newest_in_topic(reader, &forum, releases).await?;
    refused(
        "send_message to the forum without a Topic",
        sender
            .try_call(
                "send_message",
                json!({ "chat_id": forum, "text": run.mark("§56 x") }),
            )
            .await?,
        "is a forum",
    )?;
    let answer = sender
        .call(
            "send_message",
            json!({ "chat_id": forum, "topic": releases, "text": run.mark("§56 in releases") }),
        )
        .await?;
    let id = sent_id(&answer, &forum)?;
    sent.messages.push((forum.clone(), id));
    ensure!(answer["topic"] == json!(releases), "answered {answer}");
    let seen = held(run, &forum, id).await?;
    ensure!(
        seen.topic == Some(releases as i32),
        "Telegram holds message {id} in Topic {:?}, not Releases ({releases})",
        seen.topic
    );
    let answer = sender
        .call(
            "send_message",
            json!({ "chat_id": forum, "reply_to": m, "text": run.mark("§56 reply") }),
        )
        .await?;
    let id = sent_id(&answer, &forum)?;
    sent.messages.push((forum.clone(), id));
    ensure!(
        answer["topic"] == json!(releases) && answer["reply_to"] == json!(m),
        "reply_to alone answered {answer}"
    );
    let seen = held(run, &forum, id).await?;
    ensure!(
        seen.topic == Some(releases as i32) && seen.reply_to.map(i64::from) == Some(m),
        "Telegram holds the reply in Topic {:?}, replying to {:?}",
        seen.topic,
        seen.reply_to
    );
    refused(
        "topic 1 with a reply_to in Releases",
        sender
            .try_call(
                "send_message",
                json!({ "chat_id": forum, "topic": 1, "reply_to": m, "text": run.mark("§56 x") }),
            )
            .await?,
        "is in Topic",
    )?;
    refused(
        "topic on A",
        sender
            .try_call(
                "send_message",
                json!({ "chat_id": a, "topic": releases, "text": run.mark("§56 x") }),
            )
            .await?,
        "is not a forum",
    )?;
    run.passed("forum: no Topic is refused; topic Releases and reply_to alone land in Releases, as Telegram holds them; a reply_to in another Topic and topic outside a forum are refused");

    // 7. Too long is an error, never split; 4096 goes as one message.
    let pad = run.mark_overhead();
    let too_long = run.mark(&"x".repeat(4097 - pad));
    refused(
        "4097 characters",
        sender
            .try_call(
                "send_message",
                json!({ "chat_id": a, "text": too_long, "format": "plain" }),
            )
            .await?,
        "text is 4097 characters once formatted",
    )
    .and_then(|m| {
        ensure!(
            m.contains("not split"),
            "the error doesn't say it is not split: {m}"
        );
        Ok(m)
    })?;
    let longest = run.mark(&"x".repeat(4096 - pad));
    let answer = sender
        .call(
            "send_message",
            json!({ "chat_id": a, "text": longest, "format": "plain" }),
        )
        .await?;
    let id = sent_id(&answer, &a)?;
    sent.messages.push((a.clone(), id));
    let seen = held(run, &a, id).await?;
    ensure!(
        seen.text.chars().count() == 4096,
        "Telegram holds {}",
        run.describe(&seen.text)
    );
    run.passed("4097 characters: an error naming the length, not split; 4096: one message");

    // Keep the formatted message in A for its Human check.
    sent.messages.remove(0);
    Ok(())
}

fn instructions(session: &McpSession) -> Result<String> {
    Ok(session.initialize_result()?["instructions"]
        .as_str()
        .context("the server gives no instructions")?
        .to_string())
}

/// The message id of a send_message answer, after checking it is `sent`
/// into `chat` at once, with nothing more to do.
fn sent_id(answer: &Value, chat: &str) -> Result<i64> {
    ensure!(
        answer["status"] == "sent" && answer["chat_id"] == json!(chat),
        "send_message answered {answer}"
    );
    let extra: Vec<&String> = answer
        .as_object()
        .into_iter()
        .flat_map(|o| o.keys())
        .filter(|k| !ANSWER_KEYS.contains(&k.as_str()))
        .collect();
    ensure!(extra.is_empty(), "send_message's answer has {extra:?}");
    ensure!(
        answer["date"].as_str().is_some_and(|d| d.ends_with('Z')),
        "send_message's date is not UTC: {}",
        answer["date"]
    );
    answer["message_id"]
        .as_i64()
        .context("send_message gave no message_id")
}

/// The message Telegram holds, which must exist.
async fn held(run: &Run, chat: &str, id: i64) -> Result<SeenMessage> {
    run.world
        .driver
        .message(chat, id)
        .await?
        .with_context(|| format!("Telegram holds no message {id} in {chat}"))
}

fn check_formatted(seen: &SeenMessage) -> Result<()> {
    let want = [
        (EntityKind::Bold, "§56"),
        (EntityKind::Italic, "at once"),
        (EntityKind::TextUrl, "the spec"),
    ];
    for (kind, words) in want {
        let entity = seen
            .entities
            .iter()
            .find(|e| e.kind == kind)
            .with_context(|| format!("Telegram holds no {kind:?} entity"))?;
        ensure!(
            entity.covers(&seen.text) == words,
            "the {kind:?} entity doesn't cover {words:?}"
        );
    }
    let link = seen.entities.iter().find(|e| e.kind == EntityKind::TextUrl);
    ensure!(
        link.and_then(|l| l.url.as_deref())
            .is_some_and(|u| u.trim_end_matches('/') == "https://modelcontextprotocol.io"),
        "the link goes elsewhere: {:?}",
        link.and_then(|l| l.url.clone())
    );
    ensure!(
        !seen.text.contains("**") && !seen.text.contains('_'),
        "Markdown marks are left in the text Telegram holds"
    );
    Ok(())
}

/// Whether the Peer got exactly `text` from the Test account, within ~5 s.
async fn peer_got(run: &Run, text: &str) -> Result<bool> {
    for _ in 0..10 {
        if run
            .world
            .peer
            .received_from_test_account(run.world.test_account, text)
            .await?
        {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(false)
}

/// The T of "… after T s" in the duplicate error.
fn seconds_after(message: &str) -> Option<u64> {
    message
        .rsplit("after ")
        .next()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_wait_of_the_duplicate_error() {
        assert_eq!(
            super::seconds_after(
                "already sent: message 5 in user:1~2 has this very text, sent 3 s ago; it is not sent twice. Send it twice, after 57 s"
            ),
            Some(57)
        );
        assert_eq!(super::seconds_after("no wait"), None);
    }
}
