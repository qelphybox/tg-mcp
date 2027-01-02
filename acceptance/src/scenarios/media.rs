//! `media` (#212, #191): a `write` Grant gets an Upload link, the harness
//! puts files on its page as a browser's form would (`curl -F`), and
//! `send_media` sends them:
//! - the page takes one file, refuses one over 10 MB (413) and keeps the
//!   link for a file that fits;
//! - `dry_run` shows the chat, the file and the caption, and sends nothing;
//! - a photo with a caption into A, a document into the forum's Releases
//!   Topic, a voice message into A: the Peer sees each, the document with its
//!   name and size, the voice message with its length;
//! - the same photo and caption again within a minute is refused;
//! - a sent file's link is gone; everything sent is deleted with
//!   `delete_messages`.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};

use super::util::{refused, stops_everything};
use crate::{
    fixtures::Fixtures,
    run::{McpSession, Run, Scenario},
    world::{PeerPlace, SeenFile},
};

pub const SCENARIO: Scenario = Scenario {
    id: "media",
    title: "upload_file's page takes one file (413 over 10 MB); send_media dry_run sends nothing; a photo into A, a document into a Topic, a voice message: the Peer sees each; a duplicate is refused; delete_messages removes them",
    run: |run| Box::pin(media_cleaning_up(run)),
};

const PNG: &[u8] = include_bytes!("../../../assets/icon/icon-128.png");
const VOICE: &[u8] = include_bytes!("../../fixtures/voice-ask-not.ogg");
const BOUNDARY: &str = "----tgmcpaccept7MA4YWxk";

/// What the run sent, `(chat, id)`, to delete afterwards.
#[derive(Default)]
struct Undo(Vec<(String, i64)>);

async fn media_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = media(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let mut notes = Vec::new();
        for (chat, id) in &undo.0 {
            if let Err(e) = run.world.driver.delete_message(chat, *id).await {
                notes.push(format!("deleting {id}: {e:#}"));
            }
        }
        if result.is_ok() {
            ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
        }
    }
    result
}

async fn media(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let test_account = run.world.test_account;
    let writer = run.login(&["write"]).await?;
    let fixtures = Fixtures::resolve(&writer, run.world.peer_account).await?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    // 1. The page: one file, nothing over 10 MB.
    let (id, url) = link(&writer).await?;
    let page = http.get(&url).send().await?;
    ensure!(
        page.status() == StatusCode::OK,
        "the Upload link's page answered {}",
        page.status()
    );
    ensure!(
        page.headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.as_bytes())
            == Some(b"no-store"),
        "the Upload page may be cached"
    );
    let early = refused(
        "send_media before the upload",
        writer
            .try_call(
                "send_media",
                json!({ "chat_id": fixtures.a, "upload_id": id, "kind": "photo" }),
            )
            .await?,
        "nothing was uploaded",
    );
    early?;
    let big = vec![b'x'; 10 * 1024 * 1024 + 1];
    let (status, _) = put(&http, &url, "big.bin", &big).await?;
    ensure!(
        status == StatusCode::PAYLOAD_TOO_LARGE,
        "a file over 10 MB: the page answered {status}"
    );
    let (status, body) = put(&http, &url, "tgmcp.png", PNG).await?;
    ensure!(
        status == StatusCode::OK,
        "the PNG: the page answered {status}"
    );
    ensure!(
        body.contains("tgmcp.png"),
        "the page doesn't confirm the file"
    );
    let (status, _) = put(&http, &url, "again.png", PNG).await?;
    ensure!(
        status == StatusCode::CONFLICT,
        "a second file on the same link: the page answered {status}"
    );
    run.passed(format!(
        "upload_file: the page is no-store; send_media before the upload says nothing was uploaded; 10 MB + 1 byte → 413; the PNG ({} bytes) → 200; a second file → 409",
        PNG.len()
    ));

    // 2. dry_run: what and where, nothing sent.
    let caption = run.mark("§media photo");
    let formatted = format!("**Photo** {caption}");
    let caption = format!("Photo {caption}");
    let preview = writer
        .call(
            "send_media",
            json!({
                "chat_id": fixtures.a, "upload_id": id, "kind": "photo",
                "caption": formatted, "dry_run": true,
            }),
        )
        .await?;
    ensure!(
        preview["status"] == "preview"
            && preview["chat_id"] == fixtures.a
            && preview["chat_title"].is_string()
            && preview["file"]["name"] == "tgmcp.png"
            && preview["file"]["mime_type"] == "image/png"
            && preview["file"]["size_bytes"] == PNG.len()
            && preview["caption"] == caption.as_str()
            && preview["caption_formatting"][0]["format"] == "bold"
            && preview.get("message_id").is_none(),
        "dry_run answered {preview}"
    );
    ensure!(
        run.world
            .peer
            .file_from_test_account(test_account, PeerPlace::A, &caption)
            .await?
            .is_none(),
        "after dry_run the Peer sees the photo"
    );
    run.passed("send_media dry_run: the chat's title, tgmcp.png image/png and its size, the caption bold; the Peer sees nothing");

    // 3. The photo into A.
    let photo = send(
        &writer,
        json!({ "chat_id": fixtures.a, "upload_id": id, "kind": "photo", "caption": formatted }),
    )
    .await?;
    undo.0.push((fixtures.a.clone(), photo));
    let seen = peer_file(run, PeerPlace::A, &caption).await?;
    check_seen(run, &seen, "photo", None)?;
    let gone = http.get(&url).send().await?;
    ensure!(
        gone.status() == StatusCode::NOT_FOUND,
        "the sent file's link answered {}",
        gone.status()
    );
    // The same bytes and caption again, through a new link.
    let (again, again_url) = link(&writer).await?;
    put(&http, &again_url, "tgmcp.png", PNG).await?;
    refused(
        "the same photo and caption again",
        writer
            .try_call(
                "send_media",
                json!({ "chat_id": fixtures.a, "upload_id": again, "kind": "photo", "caption": formatted }),
            )
            .await?,
        "already sent",
    )?;
    run.passed(format!(
        "photo into A: message {photo}{}; its link is gone; the same photo and caption again: refused (already sent)",
        peer_saw(&seen)
    ));

    // 4. A document into the forum's Releases Topic.
    let notes = format!("{}\n", run.mark("§media notes"));
    let (doc_id, doc_url) = link(&writer).await?;
    put(&http, &doc_url, "release-notes.txt", notes.as_bytes()).await?;
    let doc_caption = run.mark("§media document");
    let releases = i32::try_from(fixtures.releases).context("the Releases Topic id")?;
    let document = send(
        &writer,
        json!({
            "chat_id": fixtures.forum, "upload_id": doc_id, "kind": "document",
            "caption": doc_caption, "format": "plain", "topic": releases,
        }),
    )
    .await?;
    undo.0.push((fixtures.forum.clone(), document));
    let seen = peer_file(run, PeerPlace::Forum { topic: releases }, &doc_caption).await?;
    check_seen(
        run,
        &seen,
        "document",
        Some(("release-notes.txt", notes.len() as u64)),
    )?;
    run.passed(format!(
        "document into the Releases Topic: message {document}{}",
        peer_saw(&seen)
    ));

    // 5. A voice message into A.
    let (voice_id, voice_url) = link(&writer).await?;
    put(&http, &voice_url, "ask-not.ogg", VOICE).await?;
    let voice_caption = run.mark("§media voice");
    let answer = writer
        .call(
            "send_media",
            json!({
                "chat_id": fixtures.a, "upload_id": voice_id, "kind": "voice",
                "caption": voice_caption, "format": "plain",
            }),
        )
        .await?;
    ensure!(
        answer["status"] == "sent" && answer["file"]["duration_s"] == 11,
        "the voice message: send_media answered {answer}"
    );
    let voice = answer["message_id"]
        .as_i64()
        .with_context(|| format!("send_media answered {answer}"))?;
    undo.0.push((fixtures.a.clone(), voice));
    let seen = peer_file(run, PeerPlace::A, &voice_caption).await?;
    check_seen(run, &seen, "voice", None)?;
    if let Some(file) = &seen {
        ensure!(
            file.duration_s == Some(11),
            "the Peer sees a voice message of {:?} s, not 11",
            file.duration_s
        );
    }
    run.passed(format!(
        "voice message into A: message {voice}, 11 s{}",
        peer_saw(&seen)
    ));

    // 6. All of it is the server's to delete.
    for (chat, ids) in [
        (&fixtures.a, vec![photo, voice]),
        (&fixtures.forum, vec![document]),
    ] {
        let deleted = writer
            .call(
                "delete_messages",
                json!({ "chat_id": chat, "message_ids": ids }),
            )
            .await?;
        ensure!(
            deleted["deleted"] == ids.len(),
            "delete_messages answered {deleted}"
        );
    }
    undo.0.clear();
    run.passed("delete_messages: the three files are gone");
    Ok(())
}

/// A fresh Upload link: `(upload_id, url)`.
async fn link(writer: &McpSession) -> Result<(String, String)> {
    let answer = writer.call("upload_file", json!({})).await?;
    ensure!(
        answer["max_bytes"] == 10 * 1024 * 1024,
        "upload_file answered {answer}"
    );
    let id = answer["upload_id"].as_str();
    let url = answer["url"].as_str();
    match (id, url) {
        (Some(id), Some(url)) => Ok((id.to_string(), url.to_string())),
        _ => anyhow::bail!("upload_file answered {answer}"),
    }
}

/// One file on the page, as a browser's form sends it.
async fn put(
    http: &reqwest::Client,
    url: &str,
    name: &str,
    bytes: &[u8],
) -> Result<(StatusCode, String)> {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let res = http
        .post(url)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
        .send()
        .await?;
    Ok((res.status(), res.text().await.unwrap_or_default()))
}

/// send_media, sent: the new message's id.
async fn send(writer: &McpSession, arguments: Value) -> Result<i64> {
    let answer = writer.call("send_media", arguments).await?;
    ensure!(answer["status"] == "sent", "send_media answered {answer}");
    answer["message_id"]
        .as_i64()
        .with_context(|| format!("send_media answered {answer}"))
}

/// The file the Peer sees under `caption` in `place`, within five seconds.
async fn peer_file(run: &Run, place: PeerPlace, caption: &str) -> Result<Option<SeenFile>> {
    let real = run.world.name == "real";
    for _ in 0..10 {
        let file = run
            .world
            .peer
            .file_from_test_account(run.world.test_account, place, caption)
            .await?;
        if file.is_some() || !real {
            return Ok(file);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    anyhow::bail!("the Peer never saw the file captioned {caption:?}")
}

fn check_seen(
    run: &Run,
    seen: &Option<SeenFile>,
    kind: &str,
    document: Option<(&str, u64)>,
) -> Result<()> {
    let Some(file) = seen else {
        ensure!(run.world.name != "real", "the Peer sees no {kind}");
        return Ok(());
    };
    ensure!(
        file.kind == kind,
        "the Peer sees a {}, not a {kind}",
        file.kind
    );
    if let Some((name, size)) = document {
        ensure!(
            file.name.as_deref() == Some(name) && file.size == Some(size),
            "the Peer sees the document as {file:?}"
        );
    }
    Ok(())
}

fn peer_saw(seen: &Option<SeenFile>) -> String {
    match seen {
        Some(file) => format!(
            ", the Peer sees a {}{}",
            file.kind,
            file.name
                .as_ref()
                .map(|n| format!(" {n} of {} bytes", file.size.unwrap_or(0)))
                .unwrap_or_default()
        ),
        None => String::new(),
    }
}
