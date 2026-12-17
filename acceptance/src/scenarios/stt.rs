//! `stt`: get_media `transcribe` with the server's own speech-to-text (#59,
//! ADR-0006). The Peer sends the Test account a voice message and a video
//! message (eleven seconds of speech); the Test account has no Premium, so
//! Telegram won't transcribe them (or its weekly trial runs out) and the
//! server hears them itself: `transcribed_by: "server"`, the words said,
//! and none of them in the server's log.
//!
//! Needs a server with speech-to-text: `TG_ACCEPT_STT_MODEL` set to a model
//! file (`scripts/stt-model.sh tiny <dir>`), which the acceptance workflow
//! does. A published image without it (the default one) has nothing to
//! check here.

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;

use super::util::server_log;
use crate::{
    fixtures::Fixtures,
    run::{Run, Scenario},
    world::{Clip, PeerPlace},
};

pub const SCENARIO: Scenario = Scenario {
    id: "stt",
    title: "get_media transcribe: the server hears a voice message and a video message when Telegram won't",
    run: |run| Box::pin(stt(run)),
};

/// What the clips say, as words: what any transcription must hold.
const SAID: &str = "ask not what your country can do for you";

async fn stt(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let tools = session.tool_list().await?;
    let description = tools
        .iter()
        .find(|t| t["name"] == "get_media")
        .and_then(|t| t["description"].as_str())
        .context("no get_media tool")?
        .to_string();
    let world = run.world.clone();
    let has_stt = description.contains("this server transcribes it");
    if !has_stt {
        if world.name == "fake" || world.label.contains("image") {
            // The fake world's server has no model; a published image is the
            // default one unless it is an -stt one with a model mounted.
            run.passed(format!(
                "{}: the server has no speech-to-text, nothing to check",
                world.label
            ));
            return Ok(());
        }
        bail!(
            "the server under test has no speech-to-text: set TG_ACCEPT_STT_MODEL to a \
             whisper.cpp model (scripts/stt-model.sh tiny <dir>); the acceptance workflow does"
        );
    }
    ensure!(
        description.contains("transcribed_by"),
        "get_media's description doesn't name transcribed_by"
    );
    run.passed("get_media's description says the server transcribes when Telegram won't, and names transcribed_by");

    let mut posted = Vec::new();
    for clip in [Clip::Voice, Clip::Round] {
        match world.peer.post_clip(world.test_account, clip).await? {
            Some(id) => posted.push(id),
            None => {
                // The fake world takes no messages at run time.
                run.passed("the fake world takes no messages at run time: nothing to transcribe");
                return Ok(());
            }
        }
    }
    run.passed("the Peer sent the Test account a voice message and a video message (11 s of speech each) in A");

    let result = transcribe_both(run, &session).await;
    // Whatever happened, the Peer takes its clips back.
    let cleanup = world
        .peer
        .delete_posts(world.test_account, PeerPlace::A, &posted)
        .await;
    let by = result?;
    cleanup.context("deleting the Peer's clips")?;

    if by.iter().all(|b| b == "telegram") {
        bail!(
            "Telegram transcribed both clips itself (the Test account has Premium or trial \
             transcriptions left): the server's fallback wasn't reached; run again once the \
             week's trial is used up"
        );
    }

    if let Some(log) = server_log(run)? {
        ensure!(
            log.contains("server transcription done"),
            "the server's log has no `server transcription done` line"
        );
        for words in ["your country", "fellow Americans", "ask not"] {
            ensure!(
                !log.to_lowercase().contains(&words.to_lowercase()),
                "the server's log holds what was said ({words:?})"
            );
        }
        run.passed("the server's log has `server transcription done` lines (ids, sizes, times) and none of the words said");
    }
    Ok(())
}

/// Both clips as the Test account sees them in A, transcribed; who heard
/// each.
async fn transcribe_both(run: &mut Run, session: &crate::run::McpSession) -> Result<Vec<String>> {
    let fixtures = Fixtures::resolve(session, run.world.peer_account).await?;
    let a = fixtures.a.clone();
    let page = session
        .call("get_messages", json!({ "chat_id": a, "limit": 10 }))
        .await?;
    let newest = |kind: &str| -> Result<i64> {
        page["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["media"]["kind"] == kind && m["outgoing"] != true)
            .and_then(|m| m["id"].as_i64())
            .with_context(|| format!("no {kind} from the Peer among A's latest messages"))
    };
    let mut by = Vec::new();
    for (kind, name) in [("voice", "voice message"), ("video_note", "video message")] {
        let id = newest(kind)?;
        let answer = session
            .call(
                "get_media",
                json!({ "chat_id": a, "message_id": id, "mode": "transcribe" }),
            )
            .await
            .with_context(|| format!("transcribing the {name}"))?;
        ensure!(
            answer["kind"] == kind,
            "the {name} came back as {}",
            answer["kind"]
        );
        let heard = &answer["transcribe"];
        let who = heard["transcribed_by"]
            .as_str()
            .with_context(|| format!("no transcribed_by for the {name}: {heard}"))?
            .to_string();
        match (who.as_str(), heard["status"].as_str()) {
            ("server", Some("done")) => {
                ensure!(
                    heard.get("trial_remaining").is_none() && heard.get("retry_after_s").is_none(),
                    "the server's transcription carries Telegram's fields: {heard}"
                );
                ensure!(heard["text_truncated"] == false, "{heard}");
            }
            ("telegram", Some("done" | "pending")) => {}
            other => bail!("the {name}: unexpected {other:?}: {heard}"),
        }
        if heard["status"] == "done" {
            let text = words(heard["text"].as_str().unwrap_or_default());
            ensure!(
                text.contains(SAID),
                "the {name} ({who}) doesn't say {SAID:?}: {} characters heard",
                text.chars().count()
            );
        }
        run.passed(format!(
            "the {name} (message {id}): transcribed_by {who}, `{SAID}` heard"
        ));
        by.push(who);
    }
    Ok(by)
}

/// `text` lower-cased, letters and single spaces only.
fn words(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_ignore_case_and_punctuation() {
        assert!(
            words("And so, my fellow Americans: Ask not what your country can do for you,")
                .contains(SAID)
        );
    }
}
