//! `bot-deploy`: bots on Telegram Serverless, beta (#220). The test bot,
//! connected through a one-time page as in `bot-token`, under the same
//! guard (the probe run's `getMe` is the token's own app id):
//!
//! 1. `deploy_bot` deploys `handlers/message.js`, which replies with this
//!    run's mark, and a task; the webhook is in sync, the link is the bot's;
//! 2. the Driver writes to the bot and waits for the mark in its reply;
//! 3. `run_bot` on a module given only in `files` returns another mark, and
//!    deploys nothing;
//! 4. `read_bot` shows the new revision, the files and the handler's text;
//! 5. `deploy_bot` adds a schedule (`0 3 * * *`, on the task), `read_bot`
//!    lists it with a next run, and `remove_schedules` removes it. The test
//!    doesn't wait for it to fire.
//!
//! The next run's deploy overwrites the handler, so there is no reset.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use tg_mcp::serverless::BotToken;

use super::bot_token::{connect, guard, paste};
use crate::run::{McpSession, Run, Scenario};

pub const SCENARIO: Scenario = Scenario {
    id: "bot-deploy",
    title: "Bots on Serverless (beta): deploy a handler the bot answers with, run a module without deploying, read the revision, add and remove a cron schedule",
    run: |run| Box::pin(bot_deploy(run)),
};

/// The task the schedule runs; it does nothing.
const TASK: &str = "tgmcp_tick";
/// The schedule added and removed again.
const SCHEDULE: &str = "tgmcp_accept";
/// How long the bot may take to answer.
const REPLY_WAIT: Duration = Duration::from_secs(90);

async fn bot_deploy(run: &mut Run) -> Result<()> {
    let world = run.world.clone();
    let bot = world.bot.as_ref().context(
        "`bot-deploy` needs the test bot: TG_ACCEPT_BOT_TOKEN (the GitHub environment \
         `acceptance`, or scripts/accept-setup.sh)",
    )?;
    let token = BotToken::parse(&bot.token)
        .map_err(|e| anyhow!("TG_ACCEPT_BOT_TOKEN is not a CLI Access token: {e}"))?;
    let bot_id = token
        .app_number()
        .context("TG_ACCEPT_BOT_TOKEN's app id is too long to be a bot id")?;
    let username = guard(bot, &token, bot_id).await?;
    run.passed(format!(
        "guard: the probe run's getMe is the token's app id {bot_id} (@{username})"
    ));

    let session = run.login(&["bots"]).await?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let link = connect(&session, None).await?;
    let (status, body) = paste(&http, &link, &bot.token).await?;
    ensure!(
        status.is_success() && body.contains(&format!("Connected @{username}")),
        "pasting the test bot's token: {status}"
    );
    let before = read(&session, bot_id).await?["revision"].as_i64();

    // 1. The handler answers with this run's mark.
    let mark = run.mark("bot-deploy reply");
    let handler = format!(
        "import {{ api }} from 'sdk';\n\
         export default async function (message) {{\n  \
         await api.sendMessage({{ chat_id: message.chat.id, text: '{mark}' }});\n}}\n"
    );
    let deployed = session
        .call(
            "deploy_bot",
            json!({
                "bot_id": bot_id,
                "files": [
                    { "path": "handlers/message.js", "text": handler },
                    { "path": format!("tasks/{TASK}.js"), "text": "export default async () => {};\n" },
                ],
            }),
        )
        .await?;
    ensure!(
        deployed["status"] == "deployed",
        "deploy_bot answered {}",
        deployed["status"]
    );
    let revision = deployed["revision"]
        .as_i64()
        .context("deploy_bot without a revision")?;
    ensure!(
        before.is_none_or(|b| revision > b),
        "deploy_bot's revision {revision} isn't after {before:?}"
    );
    ensure!(
        deployed["changed"]
            .as_array()
            .is_some_and(|c| c.contains(&json!("handlers/message.js"))),
        "deploy_bot's changed: {}",
        deployed["changed"]
    );
    ensure!(
        deployed["webhook_in_sync"] == true,
        "after the deploy the webhook isn't in sync: {}",
        deployed["webhook_in_sync"]
    );
    ensure!(
        deployed["link"] == format!("https://t.me/{username}"),
        "deploy_bot's link: {}",
        deployed["link"]
    );
    let mini_app = format!("https://app{bot_id}.tgcloud.ai/");
    ensure!(
        deployed["mini_app_url"] == mini_app,
        "deploy_bot's mini_app_url: {}",
        deployed["mini_app_url"]
    );
    run.passed(format!(
        "deploy_bot: handlers/message.js and tasks/{TASK}.js deployed as revision {revision} (was {before:?}), webhook in sync, link https://t.me/{username}, mini_app_url {mini_app}"
    ));

    // 2. The bot answers the Test account with the mark.
    let ask = run.mark("bot-deploy ping");
    match world
        .driver
        .ask_bot(&username, &ask, &mark, REPLY_WAIT)
        .await?
    {
        Some(true) => run.passed(format!(
            "the Driver wrote to @{username}; the deployed handler replied with this run's mark"
        )),
        Some(false) => anyhow::bail!(
            "@{username} didn't reply with this run's mark within {} s of the Driver's message",
            REPLY_WAIT.as_secs()
        ),
        None => run.passed("this world can't write to a bot: the reply isn't checked"),
    }

    // 3. run_bot returns a mark without deploying.
    let run_mark = run.mark("bot-deploy run");
    let ran = session
        .call(
            "run_bot",
            json!({
                "bot_id": bot_id,
                "module": "tasks/tgmcp_mark.js",
                "files": [{
                    "path": "tasks/tgmcp_mark.js",
                    "text": format!("export default async () => {{ return \"{run_mark}\"; }};\n"),
                }],
            }),
        )
        .await?;
    ensure!(
        ran["value"] == json!(run_mark),
        "run_bot didn't return the mark (error: {})",
        ran["error"]
    );

    // 4. read_bot: the deploy's revision, untouched by the run.
    let overview = read(&session, bot_id).await?;
    ensure!(
        overview["mini_app_url"] == mini_app,
        "read_bot's mini_app_url: {}",
        overview["mini_app_url"]
    );
    ensure!(
        overview["revision"].as_i64() == Some(revision),
        "read_bot's revision {} isn't the deploy's {revision}",
        overview["revision"]
    );
    let paths: Vec<&str> = overview["files"]
        .as_array()
        .context("read_bot without files")?
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    ensure!(
        paths.contains(&"handlers/message.js") && !paths.contains(&"tasks/tgmcp_mark.js"),
        "read_bot's files: {paths:?}"
    );
    let file = session
        .call(
            "read_bot",
            json!({ "bot_id": bot_id, "path": "handlers/message.js" }),
        )
        .await?;
    ensure!(
        file["file"]["text"]
            .as_str()
            .is_some_and(|t| t.contains(&mark)),
        "read_bot's handlers/message.js isn't the deployed one"
    );
    run.passed(format!(
        "run_bot returned the mark of a module given only in files; read_bot: revision {revision} still, the handler's text, and no tasks/tgmcp_mark.js deployed"
    ));

    // 5. A schedule: added, listed with its next run, removed.
    let scheduled = session
        .call(
            "deploy_bot",
            json!({
                "bot_id": bot_id,
                "schedules": { SCHEDULE: { "task": TASK, "cron": "0 3 * * *" } },
            }),
        )
        .await?;
    ensure!(
        scheduled["status"] == "deployed"
            && scheduled["schedules_set"]
                .as_array()
                .is_some_and(|s| s.contains(&json!(SCHEDULE))),
        "deploy_bot with a schedule: {} {}",
        scheduled["status"],
        scheduled["schedules_set"]
    );
    let listed = read(&session, bot_id).await?;
    let schedule = listed_schedule(&listed).context("read_bot doesn't list the schedule")?;
    ensure!(
        schedule["task"] == TASK && schedule["cron"] == "0 3 * * *",
        "read_bot's schedule: {schedule}"
    );
    let next_run = schedule["next_run"]
        .as_str()
        .context("read_bot's schedule has no next run")?
        .to_string();
    let removed = session
        .call(
            "deploy_bot",
            json!({ "bot_id": bot_id, "remove_schedules": [SCHEDULE] }),
        )
        .await?;
    ensure!(
        removed["schedules_removed"] == json!([SCHEDULE]),
        "remove_schedules: {}",
        removed["schedules_removed"]
    );
    ensure!(
        listed_schedule(&read(&session, bot_id).await?).is_none(),
        "read_bot still lists the schedule after remove_schedules"
    );
    run.passed(format!(
        "deploy_bot added schedule {SCHEDULE} (0 3 * * *, task {TASK}); read_bot listed it, next run {next_run}; remove_schedules removed it"
    ));
    Ok(())
}

async fn read(session: &McpSession, bot_id: i64) -> Result<Value> {
    session.call("read_bot", json!({ "bot_id": bot_id })).await
}

/// The test schedule in read_bot's overview, if listed.
fn listed_schedule(overview: &Value) -> Option<Value> {
    overview["schedules"]
        .as_array()?
        .iter()
        .find(|s| s["name"] == SCHEDULE)
        .cloned()
}
