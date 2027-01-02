//! `scopes`: Scopes as flags (ADR-0012, #218). Each set Consent can grant
//! (`read`, `read draft`, `read bots`, `read draft bots`, `read write`) is
//! granted as that `scope` string, lists exactly its tools and is refused the
//! next one up, naming the flag it lacks, with nothing written to A. A
//! stored `write` Grant lists the bot tools (#219) with everything else. Then the operator's switch, on the same database:
//! `TG_MCP_WRITES=drafts` advertises and offers Read and Drafts, and the
//! stored Grants work without bots or sending; `off` advertises and offers
//! Read only; back on, the `write` Grant has everything again.

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::util::latest;
use crate::{
    fixtures::Fixtures,
    forms::Form,
    login::LoginFlow,
    run::{McpSession, Run, Scenario},
    world::{Restart, Who},
};

pub const SCENARIO: Scenario = Scenario {
    id: "scopes",
    title: "Scopes are flags: read, read draft, read bots, read draft bots and read write each list their tools and are refused the rest; TG_MCP_WRITES=drafts and off",
    run: |run| Box::pin(scopes_restoring(run)),
};

/// The tools of `bots` (#219).
const BOT_TOOLS: [&str; 7] = [
    "connect_bot",
    "deploy_bot",
    "forget_bot",
    "list_bots",
    "migrate_bot",
    "read_bot",
    "run_bot",
];

/// The tools of `write` besides `save_draft`.
const SENDING: [&str; 10] = [
    "send_message",
    "react",
    "mark_read",
    "edit_message",
    "pin_message",
    "delete_messages",
    "send_poll",
    "vote",
    "upload_file",
    "send_media",
];

/// The scenario, then the server back as the run started it, whatever
/// happened: the scenarios after this one expect writing on.
async fn scopes_restoring(run: &mut Run) -> Result<()> {
    let restart = run
        .world
        .restart
        .clone()
        .context("`scopes` restarts the server with TG_MCP_WRITES: run it on a server the harness starts, not --target")?;
    let result = scopes(run, restart.as_ref()).await;
    let restored = restart.restart(&[]).await;
    result?;
    restored.context("starting the server again with writing on")
}

async fn scopes(run: &mut Run, restart: &dyn Restart) -> Result<()> {
    // 1. Each set of flags, picked on Consent.
    let reader = run.login(&[]).await?;
    ensure!(
        reader.grant.scope == "read",
        "nothing ticked granted `{}`",
        reader.grant.scope
    );
    let fixtures = Fixtures::resolve(&reader, run.world.peer_account).await?;
    let a = fixtures.a.clone();
    let mut read_tools = reader.tools().await?;
    read_tools.sort();
    ensure!(
        !read_tools.iter().any(|t| t == "save_draft"
            || SENDING.contains(&t.as_str())
            || BOT_TOOLS.contains(&t.as_str())),
        "a read Grant lists {read_tools:?}"
    );
    let with = |extra: &[&str]| {
        let mut tools = read_tools.clone();
        tools.extend(extra.iter().map(|t| t.to_string()));
        tools.sort();
        tools
    };
    let drafting = with(&["save_draft"]);
    let botting = with(&BOT_TOOLS);
    let drafting_botting = with(&[&["save_draft"][..], &BOT_TOOLS[..]].concat());
    let writing = with(&[&["save_draft"][..], &BOT_TOOLS[..], &SENDING[..]].concat());
    let draft_before = run.world.driver.draft(&a, None).await?;
    let newest = latest(&reader, &a, 1).await?;

    refuse(run, &reader, &a, "save_draft", "needs the `draft` Scope, which this connection was not granted (it has: read). The user connects again and chooses Drafts or Write").await?;
    let told = instructions(&reader)?;
    ensure!(
        told.contains("connect again and tick Bots") && !told.contains("@BotFather"),
        "a `read` Grant is told: {told}"
    );
    run.passed(
        "`read`: the read tools only; save_draft refused, naming `draft`; told how to get bots",
    );

    let drafter = run.login(&["draft"]).await?;
    check_grant(&drafter, "read draft", &drafting).await?;
    refuse(
        run,
        &drafter,
        &a,
        "send_message",
        "needs the `write` Scope. This connection is drafts-only",
    )
    .await?;
    run.passed("`read draft`: the read tools and save_draft; send_message refused as drafts-only");

    let bots = run.login(&["bots"]).await?;
    check_grant(&bots, "read bots", &botting).await?;
    refuse(run, &bots, &a, "save_draft", "needs the `draft` Scope, which this connection was not granted (it has: read bots). The user connects again and chooses Drafts or Write").await?;
    let told = instructions(&bots)?;
    let mut at = 0;
    for step in [
        "list_bots",
        "@BotFather",
        "turn on Serverless",
        "CLI Access",
        "connect_bot",
        "never in this chat",
        "run_bot",
        "deploy_bot",
    ] {
        let found = told[at..]
            .find(step)
            .with_context(|| format!("a `read bots` Grant isn't told {step:?} in order: {told}"))?;
        at += found + step.len();
    }
    run.passed("`read bots`: the read tools and the bot tools; save_draft refused, naming `draft`; told the bot steps in order, @BotFather before any code");

    let both = run.login(&["draft", "bots"]).await?;
    check_grant(&both, "read draft bots", &drafting_botting).await?;
    refuse(run, &both, &a, "send_message", "needs the `write` Scope, which this connection was not granted (it has: read draft bots). The user connects again and chooses Write").await?;
    run.passed("`read draft bots`: the read tools, save_draft and the bot tools; send_message refused, naming `write`");

    let writer = run.login(&["write"]).await?;
    check_grant(&writer, "read write", &writing).await?;
    run.passed("`read write`: every tool, the bot tools included");

    ensure!(
        run.world.driver.draft(&a, None).await? == draft_before,
        "a refused save_draft changed A's Draft"
    );
    ensure!(
        latest(&reader, &a, 1).await? == newest,
        "a refused send_message put a message in A"
    );
    run.passed("the refused calls wrote nothing: A's Draft and newest message unchanged");

    // 2. A stored `write` Grant, after a restart: all of it, bots included.
    // The sessions end with the restart; their Grants stay.
    let [reader, drafter, bots, writer] =
        [reader, drafter, bots, writer].map(|session| session.grant.clone());
    drop(both);
    restart.restart(&[]).await?;
    let stored = run.reopen(Who::TestAccount, &writer).await?;
    ensure!(
        sorted(stored.tools().await?) == writing,
        "the stored `write` Grant lists {:?}",
        stored.tools().await?
    );
    ensure!(
        supported(run).await? == ["read", "draft", "bots", "write"],
        "scopes_supported is {:?}",
        supported(run).await?
    );
    run.passed("restarted: the stored `write` Grant lists every tool, the bot tools included; scopes_supported is read draft bots write");

    // 3. TG_MCP_WRITES=drafts: Read and Drafts; no bots, nothing sent.
    restart.restart(&[("TG_MCP_WRITES", "drafts")]).await?;
    ensure!(
        supported(run).await? == ["read", "draft"],
        "under drafts, scopes_supported is {:?}",
        supported(run).await?
    );
    let limited = run.reopen(Who::TestAccount, &writer).await?;
    ensure!(
        sorted(limited.tools().await?) == drafting,
        "under drafts, the `write` Grant lists {:?}",
        limited.tools().await?
    );
    refuse(
        run,
        &limited,
        &a,
        "send_message",
        "needs the `write` Scope, and the operator of this server allows Drafts only",
    )
    .await?;
    let limited_bots = run.reopen(Who::TestAccount, &bots).await?;
    ensure!(
        sorted(limited_bots.tools().await?) == read_tools,
        "under drafts, the `bots` Grant lists {:?}",
        limited_bots.tools().await?
    );
    let told = instructions(&limited_bots)?;
    ensure!(
        !told.contains("Bots") && !told.contains("bots"),
        "under drafts, the `bots` Grant is told: {told}"
    );
    let limited_drafter = run.reopen(Who::TestAccount, &drafter).await?;
    ensure!(
        sorted(limited_drafter.tools().await?) == drafting,
        "under drafts, the `draft` Grant lists {:?}",
        limited_drafter.tools().await?
    );
    run.passed("TG_MCP_WRITES=drafts: scopes_supported read draft; the stored `write` Grant lists the read tools and save_draft, send_message refused as the operator's doing; the `bots` Grant lists the read tools");

    let (boxes, drafted) = consent(run, &["draft"]).await?;
    ensure!(
        boxes == ["draft"],
        "under drafts, Consent offers {boxes:?}, not Drafts alone"
    );
    ensure!(
        drafted.grant.scope == "read draft",
        "under drafts, Drafts ticked granted `{}`",
        drafted.grant.scope
    );
    run.passed("TG_MCP_WRITES=drafts: Consent offers Read and Drafts only; Drafts ticked grants `read draft`");

    // 4. TG_MCP_WRITES=off: Read only.
    restart.restart(&[("TG_MCP_WRITES", "off")]).await?;
    ensure!(
        supported(run).await? == ["read"],
        "under off, scopes_supported is {:?}",
        supported(run).await?
    );
    let off = run.reopen(Who::TestAccount, &writer).await?;
    ensure!(
        sorted(off.tools().await?) == read_tools,
        "under off, the `write` Grant lists {:?}",
        off.tools().await?
    );
    refuse(
        run,
        &off,
        &a,
        "save_draft",
        "and the operator of this server turned writing off",
    )
    .await?;
    let (boxes, read_only) = consent(run, &[]).await?;
    ensure!(boxes.is_empty(), "under off, Consent offers {boxes:?}");
    ensure!(
        read_only.grant.scope == "read",
        "under off, Consent granted `{}`",
        read_only.grant.scope
    );
    run.passed("TG_MCP_WRITES=off: scopes_supported read; the stored `write` Grant lists the read tools, save_draft refused as the operator's doing; Consent offers no box and grants `read`");

    // 5. On again: the stored Grant has everything back.
    restart.restart(&[]).await?;
    let back = run.reopen(Who::TestAccount, &writer).await?;
    ensure!(
        sorted(back.tools().await?) == writing,
        "writing on again, the `write` Grant lists {:?}",
        back.tools().await?
    );
    let reader = run.reopen(Who::TestAccount, &reader).await?;
    ensure!(
        run.world.driver.draft(&a, None).await? == draft_before
            && latest(&reader, &a, 1).await? == newest,
        "a refused call under the switch changed A"
    );
    run.passed(
        "writing on again: the stored `write` Grant lists every tool; nothing refused changed A",
    );
    Ok(())
}

/// `session`'s Grant is `scope` and lists exactly `tools`.
async fn check_grant(session: &McpSession, scope: &str, tools: &[String]) -> Result<()> {
    ensure!(
        session.grant.scope == scope,
        "Consent granted `{}`, not `{scope}`",
        session.grant.scope
    );
    let listed = sorted(session.tools().await?);
    ensure!(
        listed == tools,
        "a `{scope}` Grant lists {listed:?}, not {tools:?}"
    );
    Ok(())
}

/// Calls `tool` into A and expects a refusal containing `want`.
async fn refuse(run: &Run, session: &McpSession, a: &str, tool: &str, want: &str) -> Result<()> {
    let answer = session
        .try_call(tool, json!({ "chat_id": a, "text": run.mark("refused") }))
        .await?;
    match answer {
        Err(message) if message.contains(want) => Ok(()),
        other => bail!(
            "{tool} on a `{}` Grant: {other:?}, not a refusal saying {want:?}",
            session.grant.scope
        ),
    }
}

fn sorted(mut tools: Vec<String>) -> Vec<String> {
    tools.sort();
    tools
}

/// `scopes_supported` of the authorization server's metadata.
async fn supported(run: &Run) -> Result<Vec<String>> {
    let body: Value = reqwest::get(
        run.world
            .server
            .url("/.well-known/oauth-authorization-server"),
    )
    .await?
    .json()
    .await?;
    Ok(body["scopes_supported"]
        .as_array()
        .context("no scopes_supported")?
        .iter()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect())
}

/// A Login flow asking for every Scope: the `scope` boxes Consent offers
/// (enabled ones; Read is disabled), none ticked, then `tick` ticked and
/// allowed, the Grant taken into the run.
async fn consent(run: &mut Run, tick: &[&str]) -> Result<(Vec<String>, McpSession)> {
    let mut flow = LoginFlow::start(&run.world, &["draft", "bots", "write"]).await?;
    flow.wait_logged_in(&run.world, Who::TestAccount).await?;
    let html = flow.consent_page().await?;
    let form = Form::find(&html, &format!("{}/consent", flow.login_path))?;
    let boxes = form.checkboxes("scope");
    ensure!(
        boxes.iter().all(|(_, ticked)| !ticked),
        "Consent opens with {boxes:?} ticked"
    );
    let code = flow.allow(&html, tick).await?;
    let grant = flow.token(&code).await?;
    let session = run.open_session(Who::TestAccount, grant).await?;
    Ok((boxes.into_iter().map(|(v, _)| v).collect(), session))
}

/// The `instructions` of the server's `initialize` answer.
fn instructions(session: &McpSession) -> Result<String> {
    Ok(session.initialize_result()?["instructions"]
        .as_str()
        .context("the server gives no instructions")?
        .to_string())
}
