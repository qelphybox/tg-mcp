//! `s22`: get_media mode `document` (#58), a plain-text file read by a
//! client without a shell. The Peer sends files to the Test account in A: a
//! `.txt` comes back as its text (sanitised) in a text block of its own, a
//! `.csv` without a telling MIME type by its extension, a long one cut to
//! 100000 characters and saying so; a PDF, a photo and a file over 1 MiB are
//! errors pointing to `download`. Nothing of the files reaches the logs.
//!
//! The fake Telegram takes no messages at run time: on it the files are the
//! ones the fake world seeds in A (sent by the Test account itself, saying
//! [`s22::FAKE_SENTENCE`]), and only the notes and the table have contents.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::util::{latest, refused, server_log, stops_everything};
use crate::{
    fixtures::{Fixtures, s22},
    run::{McpSession, Run, Scenario},
    world::PeerPlace,
};

pub const SCENARIO: Scenario = Scenario {
    id: "s22",
    title: "get_media document: a text file's text without a shell; PDFs, photos and big files point to download",
    run: |run| Box::pin(s22_cleaning_up(run)),
};

/// The Peer's messages to delete at the end (its own ids); the table stays
/// for the Human check.
#[derive(Default)]
struct Undo {
    posts: Vec<i32>,
}

async fn s22_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = s22_run(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let cleaned = run
            .world
            .peer
            .delete_posts(run.world.test_account, PeerPlace::A, &undo.posts)
            .await;
        if result.is_ok() {
            cleaned.context("deleting the Peer's files")?;
            run.passed("cleaned up: the Peer's files deleted but the table the Human check reads");
        }
    }
    result
}

async fn s22_run(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let a = fixtures.a.clone();

    // 1. The Peer sends the files.
    let before = latest(&session, &a, 1).await?.first().copied().unwrap_or(0);
    let marked = run.mark("s22 the key is under the violet giraffe");
    let mut sent = false;
    for file in s22::files(&marked) {
        if let Some(id) = run
            .world
            .peer
            .send_file(run.world.test_account, &file)
            .await?
        {
            sent = true;
            if file.name != s22::TABLE {
                undo.posts.push(id);
            }
        }
    }
    let (sentence, after) = if sent {
        (marked, before)
    } else {
        (s22::FAKE_SENTENCE.to_string(), 0)
    };
    let ids = arrived(&session, &a, after).await?;
    let id = |name: &str| ids[name];
    run.passed("the Peer sent a .txt, a .csv, a long .txt, a 1.1 MB .txt, a PDF and a photo to A");

    // 2. A text file: its text in a block of its own, sanitised.
    let notes = s22::notes(&sentence);
    let (document, about, text) = read(&session, &a, id(s22::NOTES)).await?;
    ensure!(
        about.starts_with(&format!(
            "Message {}: document \"{}\", text/plain, {} bytes.",
            id(s22::NOTES),
            s22::NOTES,
            notes.len()
        )),
        "the notes' first text block reads {about:?}"
    );
    ensure!(
        text == s22::notes_read(&sentence),
        "the notes' text is {} instead of the file's, sanitised",
        run.describe(&text)
    );
    ensure!(
        document
            == json!({
                "mime_type": "text/plain",
                "size_bytes": notes.len(),
                "chars": text.chars().count(),
                "text_truncated": false,
            }),
        "the notes' document is {document}"
    );
    run.passed("the .txt: its text word for word as the second text block, BOM, CR and the hidden character gone; document = text/plain, its size, not cut");

    // 3. A file without a telling MIME type, by its extension.
    let (document, _, text) = read(&session, &a, id(s22::TABLE)).await?;
    ensure!(
        text == s22::table(&sentence),
        "the table's text is {}",
        run.describe(&text)
    );
    let mime = document["mime_type"].as_str().unwrap_or_default();
    ensure!(
        mime == "text/plain" || mime == "text/csv",
        "the table's MIME type is {mime}"
    );
    run.passed(format!(
        "the .csv sent as application/octet-stream: read by its extension, word for word (reported as {mime})"
    ));

    // 4. A long file: cut to 100000 characters, and it says so. The fake
    // world's long file has no contents (its session, written at every
    // login, would carry them): the fake serves a pattern, so there only the
    // cut is checked; `tests/get_media_document.rs` checks the text.
    let long = s22::long(&sentence);
    let (document, about, text) = read(&session, &a, id(s22::LONG)).await?;
    ensure!(
        text.chars().count() == 100_000 && (!sent || long.starts_with(&text)),
        "the long file's text is {}, not its first 100000 characters",
        run.describe(&text)
    );
    ensure!(
        document["text_truncated"] == json!(true)
            && document["size_bytes"] == json!(long.len())
            && (!sent || document["chars"] == json!(s22::LONG_CHARS)),
        "the long file's document is {document}"
    );
    ensure!(
        about.contains("cut to its first 100000 characters") && about.contains("mode download"),
        "the long file's first text block doesn't say it was cut: {about:?}"
    );
    run.passed(if sent {
        "the long .txt (120000 characters): its first 100000, text_truncated, chars 120000, and the text points to download"
    } else {
        "the long .txt: cut to 100000 characters, text_truncated, and the text points to download (fake: its contents unchecked)"
    });

    // 5. A PDF, a photo and a file over 1 MB: errors pointing to download.
    for (name, says) in [
        (s22::PDF, "is a PDF"),
        (s22::PHOTO, "is a photo, not a document"),
        (s22::BIG, "up to 1 MiB"),
    ] {
        let answer = session
            .try_call("get_media", args(&a, id(name), "document"))
            .await?;
        let message = refused(name, answer, says)?;
        ensure!(
            message.contains("mode download"),
            "{name}: the error doesn't point to mode download: {message}"
        );
    }
    run.passed(
        "the PDF, the photo and the 1.1 MB file: errors saying so, pointing to mode download",
    );

    // 6. Logs: ids and sizes, never a file name (the run's marked sentence in
    // the files is checked by the invariants).
    if let Some(log) = server_log(run)? {
        ensure!(
            log.contains("media document served"),
            "the server logged no 'media document served' line"
        );
        for name in s22::NAMES {
            ensure!(!log.contains(name), "the server's log names {name}");
        }
        run.passed("the server's log has 'media document served' lines and no file name");
    }

    run.human(
        format!(
            "Once this is deployed: in claude.ai (web), with tg-mcp connected to the Test account, \
             ask «In my chat with the Peer, read message {} (s22-table.csv) with get_media mode \
             document. What is the qty of gadget?». Does it answer from the file, with no shell \
             and no download involved?",
            id(s22::TABLE)
        ),
        "Yes: 5, read with get_media mode document",
    );
    Ok(())
}

fn args(chat: &str, message_id: i64, mode: &str) -> Value {
    json!({ "chat_id": chat, "message_id": message_id, "mode": mode })
}

/// get_media `document` of message `id`: its `document`, then its two text
/// blocks (what it is, the file's text).
async fn read(session: &McpSession, chat: &str, id: i64) -> Result<(Value, String, String)> {
    let (structured, texts) = match session
        .call_with_texts("get_media", args(chat, id, "document"))
        .await?
    {
        Ok(answer) => answer,
        Err(message) => bail!("get_media document of {id} failed: {message}"),
    };
    ensure!(
        structured["mode"] == "document" && structured["kind"] == "document",
        "get_media document of {id} answered mode {} kind {}",
        structured["mode"],
        structured["kind"]
    );
    let [about, text] = <[String; 2]>::try_from(texts).map_err(|t| {
        anyhow::anyhow!("get_media document of {id}: {} text blocks, not 2", t.len())
    })?;
    Ok((structured["document"].clone(), about, text))
}

/// The ids, as the Test account sees them, of the files newer than `after`
/// in A, by name (the photo by its kind). The Test account sees the Peer's
/// messages a moment after they are sent: waits up to 30 s for all of them.
async fn arrived(session: &McpSession, chat: &str, after: i64) -> Result<HashMap<String, i64>> {
    let names = s22::NAMES;
    let mut found = HashMap::new();
    for _ in 0..30 {
        let page = session
            .call("get_messages", json!({ "chat_id": chat, "limit": 20 }))
            .await?;
        found.clear();
        for m in page["messages"].as_array().into_iter().flatten() {
            let Some(id) = m["id"].as_i64().filter(|id| *id > after) else {
                continue;
            };
            let media = &m["media"];
            let name = if media["kind"] == "photo" {
                Some(s22::PHOTO)
            } else {
                names.into_iter().find(|n| media["file_name"] == *n)
            };
            if let Some(name) = name {
                found.entry(name.to_string()).or_insert(id);
            }
        }
        if found.len() == names.len() {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let missing: Vec<&str> = names
        .into_iter()
        .filter(|n| !found.contains_key(*n))
        .collect();
    bail!("after 30 s, A doesn't show the Peer's {missing:?}")
}
