//! `bot_commands` (#170): get_chat_info on a well-known public bot lists
//! its commands.

use anyhow::{Context, Result, ensure};
use serde_json::json;

use crate::{
    fixtures::{PUBLIC_BOT, PUBLIC_BOT_COMMAND},
    run::{Run, Scenario},
};

pub const SCENARIO: Scenario = Scenario {
    id: "bot_commands",
    title: "get_chat_info on a public bot lists its commands",
    run: |run| Box::pin(bot_commands(run)),
};

async fn bot_commands(run: &mut Run) -> Result<()> {
    let session = run.login(&[]).await?;
    let bot = run.world.driver.public_bot(PUBLIC_BOT).await?;
    let info = session
        .call("get_chat_info", json!({ "chat_id": bot }))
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
    run.passed(format!(
        "get_chat_info on @{PUBLIC_BOT}: {} commands, /{PUBLIC_BOT_COMMAND} among them, each with its description",
        commands.len()
    ));
    let me = session
        .call(
            "get_chat_info",
            json!({ "chat_id": format!("user:{}", run.world.test_account) }),
        )
        .await;
    if let Ok(me) = me {
        ensure!(
            me.get("commands").is_none(),
            "the Test account has commands: {me}"
        );
        run.passed("a person (the Test account itself) has no commands");
    }
    Ok(())
}
