//! `s63`: acceptance §63, a misspelt or unknown tool parameter is an error
//! that names it and suggests the right one, for every tool; the known
//! parameters still work.

use anyhow::{Context, Result, ensure};
use serde_json::json;

use super::util::refused;
use crate::{
    fixtures::Fixtures,
    run::{Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "s63",
    title: "A misspelt or unknown tool parameter is an error naming it and the right one",
    run: |run| Box::pin(s63(run)),
};

async fn s63(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let a = &fixtures.a;
    for (tool, args, says) in [
        (
            "get_messages",
            json!({ "chat_id": a, "pinnedOnly": true }),
            "unknown parameter `pinnedOnly`; did you mean `pinned_only`?",
        ),
        (
            "list_chats",
            json!({ "archive": true }),
            "unknown parameter `archive`; did you mean `archived`?",
        ),
        (
            "search_messages",
            json!({ "query": "привет", "chat": a }),
            "unknown parameter `chat`; did you mean `chat_id`?",
        ),
        (
            "whoami",
            json!({ "foo": 1 }),
            "unknown parameter `foo`; this tool takes no parameters",
        ),
    ] {
        refused(tool, session.try_call(tool, args).await?, says)?;
    }
    run.passed("pinnedOnly, archive, chat: refused with pinned_only, archived, chat_id suggested; whoami foo: takes no parameters");

    let chats = session.call("list_chats", json!({ "limit": 3 })).await?;
    let n = chats["chats"].as_array().map(Vec::len).unwrap_or(0);
    ensure!(n == 3, "list_chats limit 3 answered {n} chats");
    run.passed("list_chats limit 3: three chats, no error");

    let tools = session.tool_list().await?;
    for tool in &tools {
        let name = tool["name"].as_str().context("a tool without a name")?;
        ensure!(
            tool["inputSchema"]["additionalProperties"] == json!(false),
            "{name}'s input schema allows other parameters"
        );
        refused(
            name,
            session.try_call(name, json!({ "foo": 1 })).await?,
            "unknown parameter `foo`",
        )?;
    }
    run.passed(format!(
        "every tool of a read Grant ({}) publishes additionalProperties: false and refuses foo before running",
        tools.len()
    ));
    Ok(())
}
