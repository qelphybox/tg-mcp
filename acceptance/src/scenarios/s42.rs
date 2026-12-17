//! `s42`: acceptance §42, the server's side of the catch_up and research
//! prompts: listed with one optional argument `query`, a multi-word request
//! arrives whole, quoted, and an absent one renders the defaults. Whether a
//! client offers them and a model follows the recipe stays by hand.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::refused;
use crate::run::{Run, Scenario};

pub const SCENARIO: Scenario = Scenario {
    id: "s42",
    title: "catch_up and research: listed with one `query`, the request arrives whole, defaults without one",
    run: |run| Box::pin(s42(run)),
};

async fn s42(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let prompts = session.prompts().await?;
    for name in ["catch_up", "research"] {
        let prompt = prompts
            .iter()
            .find(|p| p["name"] == json!(name))
            .with_context(|| format!("prompts/list has no {name}"))?;
        let args = prompt["arguments"].as_array().cloned().unwrap_or_default();
        ensure!(
            args.len() == 1 && args[0]["name"] == "query" && args[0]["required"] != json!(true),
            "{name} takes {args:?}, not one optional query"
        );
    }
    run.passed("prompts/list: catch_up and research, each with one optional argument query");

    let request = run.mark("один два три четыре");
    for name in ["research", "catch_up"] {
        let text = rendered(&session, name, json!({ "query": request })).await?;
        let line = format!("My request: {} (my words).", Value::from(request.as_str()));
        ensure!(
            text.contains(&line),
            "{name} doesn't quote the whole request as one line"
        );
    }
    run.passed("a multi-word request arrives whole, quoted, as \"My request\" in both");

    let research = rendered(&session, "research", json!({})).await?;
    ensure!(
        research
            .contains("No request yet: ask me what to research, and make no call until I answer."),
        "research without a request doesn't ask first"
    );
    let catch_up = rendered(&session, "catch_up", json!({})).await?;
    ensure!(
        catch_up.contains("No request: run the defaults below.")
            && catch_up.contains("Call `list_chats(unread_only: true)`"),
        "catch_up without a request doesn't start from the unread chats"
    );
    refused(
        "a 513-character request",
        session
            .prompt("research", json!({ "query": run.mark(&"x".repeat(500)) }))
            .await?,
        "query must be at most 512 characters",
    )?;
    run.passed("no request: research asks first, catch_up starts with list_chats(unread_only: true); over 512 characters is refused");
    Ok(())
}

/// The text of the one user message a prompt renders to.
async fn rendered(session: &crate::run::McpSession, name: &str, args: Value) -> Result<String> {
    let result = session
        .prompt(name, args)
        .await?
        .map_err(|e| anyhow::anyhow!("prompts/get {name}: {e}"))?;
    let messages = result["messages"].as_array().cloned().unwrap_or_default();
    ensure!(
        messages.len() == 1 && messages[0]["role"] == "user",
        "{name} renders {} messages",
        messages.len()
    );
    messages[0]["content"]["text"]
        .as_str()
        .map(str::to_string)
        .with_context(|| format!("{name} renders no text"))
}
