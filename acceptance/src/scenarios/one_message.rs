//! `one-message` (#189): get_messages `message_id` reads exactly one
//! message, whole. The Peer posts in the forum's General Topic a post of
//! 2500 characters and an album of three photos with the caption under the
//! second one. Read by `message_id`, the post is that message alone with its
//! text whole (the same post on a plain page is cut to 1000 characters), as
//! the Driver sees Telegram hold it; the first photo of the album brings the
//! album's caption from the second and the ids of the other two; a message
//! the forum doesn't have (the post, once the Peer deleted it) is an error;
//! nothing is marked read.
//!
//! The fake Telegram takes no messages at run time: on it the post and the
//! album are the ones the fake world seeds in the forum (sent by the Test
//! account, marked [`one_message::FAKE_MARKER`]), the missing message is an
//! id the forum never had, and the Driver sees only what was sent at run
//! time.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::{refused, stops_everything};
use crate::{
    fixtures::{Fixtures, one_message},
    run::{McpSession, Run, Scenario},
    world::PeerPlace,
};

pub const SCENARIO: Scenario = Scenario {
    id: "one-message",
    title: "get_messages message_id: one message whole, an album part with the album's caption, a missing id an error",
    run: |run| Box::pin(one_message_cleaning_up(run)),
};

/// Where the Peer posts: the forum's General Topic.
const GENERAL: PeerPlace = PeerPlace::Forum { topic: 1 };

/// An id the forum never had, for the fake world.
const NEVER_THERE: i64 = 999_999;

/// The Peer's messages still to delete at the end (its own ids).
#[derive(Default)]
struct Undo {
    posts: Vec<i32>,
}

async fn one_message_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = one_message_run(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let cleaned = run
            .world
            .peer
            .delete_posts(run.world.test_account, GENERAL, &undo.posts)
            .await;
        if result.is_ok() {
            cleaned.context("deleting the Peer's posts")?;
            run.passed("cleaned up: the Peer's posts deleted");
        }
    }
    result
}

async fn one_message_run(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let forum = fixtures.forum.clone();
    let read_before = run.world.driver.read_state(&forum, None).await?;

    // 1. The Peer sends the long post and the album.
    let marker = run.mark("one-message");
    let long_post = one_message::long_post(&marker);
    let peer = run.world.peer.clone();
    let test_account = run.world.test_account;
    let long_sent = peer.post(test_account, GENERAL, &long_post).await?;
    undo.posts.extend(long_sent);
    let album_sent = peer
        .send_album(
            test_account,
            GENERAL,
            &one_message::photos(),
            one_message::CAPTION_AT,
            &one_message::caption(&marker),
        )
        .await?;
    undo.posts.extend(album_sent.iter().flatten());
    let (long_post, caption) = match (long_sent, &album_sent) {
        (Some(_), Some(_)) => (long_post, one_message::caption(&marker)),
        _ => (
            one_message::long_post(one_message::FAKE_MARKER),
            one_message::caption(one_message::FAKE_MARKER),
        ),
    };
    ensure!(
        long_post.chars().count() > 2000,
        "the long post is only {} characters",
        long_post.chars().count()
    );

    // 2. Where they are in the forum, as the server's plain page shows them: the
    // album's three photos above the post, the post cut to 1000 characters.
    let page = session
        .call("get_messages", json!({ "chat_id": forum, "limit": 4 }))
        .await?;
    let newest: Vec<&Value> = page["messages"].as_array().into_iter().flatten().collect();
    ensure!(
        newest.len() == 4,
        "the forum's newest 4 messages: {}",
        ids(&newest)
    );
    let (album, post) = (&newest[..3], newest[3]);
    for part in album {
        ensure!(
            part["media"]["kind"] == "photo",
            "an album part is no photo: message {}",
            part["id"]
        );
    }
    let cut = post["text"].as_str().unwrap_or_default();
    ensure!(
        cut.chars().count() == 1000 && long_post.starts_with(cut.trim_end_matches('…')),
        "the plain page doesn't show the post cut to 1000 characters: {}",
        run.describe(cut)
    );
    let post_id = post["id"].as_i64().context("the post has no id")?;
    // Oldest first.
    let album_ids: Vec<i64> = album
        .iter()
        .rev()
        .filter_map(|m| m["id"].as_i64())
        .collect();
    run.passed(
        "the Peer's post and album are in the forum; a plain page cuts the post to 1000 characters",
    );

    // 3. The post by message_id: alone, whole, as Telegram holds it.
    let read = one(&session, &forum, post_id, "the long post").await?;
    let text = read["text"].as_str().unwrap_or_default();
    ensure!(
        text == long_post,
        "message_id doesn't give the post whole: {} instead of {}",
        run.describe(text),
        run.describe(&long_post)
    );
    // The usual shape: in a forum, its Topic (General is 1).
    ensure!(
        read.get("text_truncated").is_none() && read["target"] == true && read["topic"] == 1,
        "the post read by message_id: {}",
        flags(&read)
    );
    if long_sent.is_some() {
        let held = run
            .world
            .driver
            .message(&forum, post_id)
            .await?
            .context("the Driver doesn't see the post in the forum")?;
        ensure!(
            held.text == text,
            "Telegram holds {} where the server gave {}",
            run.describe(&held.text),
            run.describe(text)
        );
    }
    run.passed(format!(
        "message_id = the post: that message alone, its {} characters whole, as Telegram holds it",
        text.chars().count()
    ));

    // 4. The album's first photo: the caption from the second, the other
    // parts' ids.
    let first = one(&session, &forum, album_ids[0], "the album's first photo").await?;
    ensure!(
        first["text"] == "" && first["media"]["kind"] == "photo",
        "the first photo carries a text of its own: {}",
        run.describe(first["text"].as_str().unwrap_or_default())
    );
    ensure!(
        first["album_caption"].as_str() == Some(caption.as_str()),
        "the first photo doesn't bring the album's caption: {}",
        run.describe(first["album_caption"].as_str().unwrap_or("(none)"))
    );
    ensure!(
        first["album_message_ids"] == json!(album_ids[1..]),
        "the first photo's album_message_ids are {} instead of {:?}",
        first["album_message_ids"],
        &album_ids[1..]
    );
    let second = one(&session, &forum, album_ids[1], "the album's second photo").await?;
    ensure!(
        second["text"].as_str() == Some(caption.as_str())
            && second.get("album_caption").is_none()
            && second["album_message_ids"] == json!([album_ids[0], album_ids[2]]),
        "the second photo, which carries the caption: {}",
        flags(&second)
    );
    run.passed(
        "message_id = the album's first photo: the caption from the second photo, the other two ids",
    );

    // 5. A message the forum doesn't have.
    let missing = match long_sent {
        Some(peer_id) => {
            peer.delete_posts(test_account, GENERAL, &[peer_id])
                .await
                .context("the Peer deleting its post")?;
            undo.posts.retain(|&id| id != peer_id);
            post_id
        }
        None => NEVER_THERE,
    };
    refused(
        "message_id of a message the forum doesn't have",
        session
            .try_call(
                "get_messages",
                json!({ "chat_id": forum, "message_id": missing }),
            )
            .await?,
        &format!("no message {missing} in this chat"),
    )?;
    run.passed(format!(
        "message_id = {missing}, which the forum doesn't have: an error, no message {missing} in this chat"
    ));

    // 6. Nothing was marked read.
    let read_after = run.world.driver.read_state(&forum, None).await?;
    ensure!(
        read_after.up_to == read_before.up_to,
        "reading by message_id moved the forum's read mark from {} to {}",
        read_before.up_to,
        read_after.up_to
    );
    run.passed("the forum's read mark is where it was: reading one message marks nothing read");
    Ok(())
}

/// get_messages `message_id` = `id` in `chat`: its one message.
async fn one(session: &McpSession, chat: &str, id: i64, what: &str) -> Result<Value> {
    let page = session
        .call("get_messages", json!({ "chat_id": chat, "message_id": id }))
        .await?;
    let messages = page["messages"].as_array().cloned().unwrap_or_default();
    ensure!(
        messages.len() == 1 && messages[0]["id"] == id,
        "message_id = {what} ({id}) answered messages {}",
        ids(&messages.iter().collect::<Vec<_>>())
    );
    ensure!(
        page.get("next_before_id").is_none() && page.get("next_after_id").is_none(),
        "message_id = {what}: a page with cursors"
    );
    Ok(messages.into_iter().next().unwrap_or_default())
}

fn ids(messages: &[&Value]) -> String {
    messages
        .iter()
        .map(|m| m["id"].to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A message's fields but its text and caption (content stays out of the
/// report).
fn flags(message: &Value) -> Value {
    let mut shown = message.clone();
    if let Some(m) = shown.as_object_mut() {
        for content in ["text", "album_caption"] {
            if let Some(value) = m.get_mut(content) {
                *value = json!(format!(
                    "({} characters)",
                    value.as_str().unwrap_or_default().chars().count()
                ));
            }
        }
        m.remove("sender");
    }
    shown
}
