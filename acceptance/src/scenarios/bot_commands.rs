//! `bot-commands` (#170): get_chat_info on a well-known public bot lists
//! its commands.

use anyhow::{Context, Result, ensure};
use serde_json::json;

use crate::{
    fixtures::{Fixtures, PUBLIC_BOT, PUBLIC_BOT_COMMAND},
    run::{Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "bot-commands",
    title: "get_chat_info on a public bot lists its commands",
    run: |run| Box::pin(bot_commands(run)),
};

async fn bot_commands(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&session, run.world.peer_account).await?;
    let bot = run.world.driver.public_bot(PUBLIC_BOT).await?;
    let info = session
        .call("get_chat_info", json!({ "chat_id": bot.chat_id }))
        .await?;
    ensure!(
        info["type"] == "bot" && info["bot"] == true,
        "@{PUBLIC_BOT} is described as {}",
        info["type"]
    );
    let commands = info["commands"]
        .as_array()
        .with_context(|| format!("@{PUBLIC_BOT} has no commands: {info}"))?;
    ensure!(
        commands.iter().all(|c| {
            c["command"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && !s.starts_with('/'))
                && c["description"].is_string()
        }),
        "malformed commands: {commands:?}"
    );
    ensure!(
        commands
            .iter()
            .any(|c| c["command"] == json!(PUBLIC_BOT_COMMAND)),
        "@{PUBLIC_BOT}'s commands lack /{PUBLIC_BOT_COMMAND}: {commands:?}"
    );
    // As Telegram holds them, where the world can tell (the fake can't
    // tell its commands apart from the server's).
    if let Some(held) = &bot.commands {
        let shown: Vec<&str> = commands
            .iter()
            .filter_map(|c| c["command"].as_str())
            .collect();
        ensure!(
            shown
                == held
                    .iter()
                    .take(100)
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            "get_chat_info lists {shown:?}, Telegram holds {held:?}"
        );
    }
    run.passed(format!(
        "get_chat_info on @{PUBLIC_BOT}: {} commands as Telegram holds them, /{PUBLIC_BOT_COMMAND} among them, each with its description",
        commands.len()
    ));
    // A person (the Peer) has none: the field is left out.
    let peer = session
        .call("get_chat_info", json!({ "chat_id": fixtures.a }))
        .await?;
    ensure!(
        peer.get("commands").is_none() && peer.get("commands_truncated").is_none(),
        "the Peer has commands: {peer}"
    );
    run.passed("a person (the Peer) has no commands field");
    Ok(())
}
