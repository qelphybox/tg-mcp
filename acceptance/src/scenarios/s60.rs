//! `s60`: acceptance §60, `/forget`. It explains before anything starts; its
//! QR login (the Driver's, with the Cloud password) shows the Account's
//! connections; Cancel deletes nothing; Delete deletes exactly that Account's
//! Grants (their Tokens answer 401, the Peer's still works) and logs the
//! sessions out; a second Delete finds the login expired; without the
//! login's cookie nothing happens.
//!
//! The per-IP limits (§60 step 6) are not here: a burst would hold the
//! runner's logins for ten minutes. `cargo test --test forget` covers them.

use anyhow::{Context, Result, ensure};
use reqwest::{StatusCode, header};
use serde_json::json;

use super::util::eventually;
use crate::{
    lease::unix_now,
    login::{LoginFlow, Page, alert_of},
    run::{McpSession, Run, Scenario},
    world::Who,
};

pub const SCENARIO: Scenario = Scenario {
    id: "s60",
    title: "/forget: explains first, shows the connections, Cancel keeps them, Delete deletes exactly that account's",
    run: |run| Box::pin(s60(run)),
};

async fn s60(run: &mut Run) -> Result<()> {
    let since = unix_now() - 5;

    // 1. Before: two connections of the Test account, one of the Peer.
    let first = run.login(&[]).await?;
    let second = run.login(&[]).await?;
    let peer = run.login_as(Who::Peer, &[]).await?;

    // 2. The page explains; nothing starts.
    let intro = reqwest::get(run.world.server.url("/forget")).await?;
    ensure!(
        intro.status() == StatusCode::OK,
        "/forget answered {}",
        intro.status()
    );
    let html = intro.text().await?;
    ensure!(
        html.contains("<h1>Delete my data</h1>")
            && html.contains(r#"<form method="post" action="/forget">"#)
            && html.contains("Log in with Telegram"),
        "/forget doesn't explain itself with a Log in with Telegram button"
    );
    run.passed("GET /forget: \"Delete my data\", what it deletes, a Log in with Telegram button");

    // 3. Log in, see what would go.
    let (flow, review) = forget_login(run).await?;
    let n = connections(&review.body)?;
    let own_server = run.world.observed.is_some();
    ensure!(
        if own_server { n == 2 } else { n >= 2 },
        "the page counts {n} connections of the Test account"
    );
    ensure!(
        review.body.contains("“tg-mcp acceptance”"),
        "the page doesn't name the apps"
    );
    whoami(&first).await?;
    run.passed(format!(
        "POST /forget → the QR login (Cloud password typed; its page's footer links Delete my data) → \"Delete all?\", {n} connections, the app by name; nothing deleted yet"
    ));

    // 4. Cancel deletes nothing, and ends the check's own session.
    let cancelled = flow
        .post(&decide_path(&flow), &[("decision", "cancel")], true)
        .await?;
    ensure!(
        cancelled.status == StatusCode::OK && cancelled.body.contains("Nothing deleted"),
        "Cancel answered {}: {}",
        cancelled.status,
        alert_of(&cancelled.body)
    );
    whoami(&first).await?;
    whoami(&second).await?;
    let driver = run.world.driver.clone();
    let connected = 2; // the two Grants' own sessions
    let back = eventually(20, || {
        let driver = driver.clone();
        async move { Ok(driver.server_sessions_since(since).await? <= connected) }
    })
    .await?;
    ensure!(
        back,
        "the check's session is still in Telegram after Cancel"
    );
    run.passed("Cancel: \"Nothing deleted\", both connections still answer, the check's session is gone from Telegram");

    // 5. Delete deletes exactly the Test account's connections.
    let (flow, review) = forget_login(run).await?;
    ensure!(
        connections(&review.body)? == n,
        "the second look counts other connections than {n}"
    );
    let deleted = flow
        .post(&decide_path(&flow), &[("decision", "delete")], true)
        .await?;
    ensure!(
        deleted.status == StatusCode::OK
            && deleted.body.contains(&format!("Deleted {n} connections.")),
        "Delete answered {}: {}",
        deleted.status,
        alert_of(&deleted.body)
    );
    for (which, session) in [("first", &first), ("second", &second)] {
        let status = mcp_status(run, &session.grant.access_token).await?;
        ensure!(
            status == StatusCode::UNAUTHORIZED,
            "the {which} connection's Token answers {status} after Delete"
        );
    }
    whoami(&peer).await?;
    let gone = eventually(20, || {
        let driver = driver.clone();
        async move { Ok(driver.server_sessions_since(since).await? == 0) }
    })
    .await?;
    ensure!(
        gone,
        "the Test account's sessions of this run are still in Telegram after Delete"
    );
    run.passed(format!(
        "Delete: \"Deleted {n} connections\"; both Tokens answer 401, the Peer's connection still works; the sessions (in memory) are logged out of Telegram"
    ));

    let twice = flow
        .post(&decide_path(&flow), &[("decision", "delete")], true)
        .await?;
    ensure!(
        twice.status == StatusCode::GONE && twice.body.contains("Login expired"),
        "Delete again answered {}: {}",
        twice.status,
        alert_of(&twice.body)
    );
    let stranger = flow
        .post(
            "/login/AAAAAAAAAAAAAAAAAAAAAA/forget",
            &[("decision", "delete")],
            false,
        )
        .await?;
    ensure!(
        stranger.status == StatusCode::FORBIDDEN,
        "a Delete without the login's cookie answered {}",
        stranger.status
    );
    run.passed("Delete again: \"Login expired\" (410); a Delete without the login cookie: 403");

    // 7. The server's side: ids and counts.
    if let Some(log) = super::util::server_log(run)? {
        let lines: Vec<&str> = log.lines().filter(|l| l.contains("forget:")).collect();
        let account = format!("account_id={}", run.world.test_account);
        ensure!(
            lines
                .iter()
                .any(|l| l.contains("forget: cancelled, nothing deleted") && l.contains(&account)),
            "no \"forget: cancelled\" line with the account id"
        );
        ensure!(
            lines.iter().any(|l| l.contains("forget: grants deleted")
                && l.contains(&account)
                && l.contains(&format!("grants={n}"))),
            "no \"forget: grants deleted\" line with the account id and grants={n}"
        );
        run.passed(format!(
            "the log: \"forget: cancelled, nothing deleted\" and \"forget: grants deleted\" with the account id and grants={n}"
        ));
    }
    Ok(())
}

/// `POST /forget`, the QR login through the Driver, and the review page.
async fn forget_login(run: &Run) -> Result<(LoginFlow, Page)> {
    let mut flow = LoginFlow::start_forget(&run.world).await?;
    flow.wait_logged_in(&run.world, Who::TestAccount).await?;
    ensure!(
        flow.password_typed || run.world.cloud_password.is_none(),
        "the /forget login never asked for the Cloud password"
    );
    let login_page = flow.get(&flow.login_path).await?;
    ensure!(
        login_page
            .body
            .contains(r#"<a href="/forget">Delete my data</a>"#),
        "the login page's footer doesn't link /forget"
    );
    let review = flow.get(&decide_path(&flow)).await?;
    ensure!(
        review.status == StatusCode::OK && review.body.contains("<h1>Delete all?</h1>"),
        "the /forget review answered {}: {}",
        review.status,
        alert_of(&review.body)
    );
    Ok((flow, review))
}

fn decide_path(flow: &LoginFlow) -> String {
    format!("{}/forget", flow.login_path)
}

/// The N of "This server holds <b>N connections</b>".
fn connections(html: &str) -> Result<usize> {
    html.split("This server holds <b>")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse().ok())
        .context("the review page names no number of connections")
}

async fn whoami(session: &McpSession) -> Result<()> {
    session.call("whoami", json!({})).await.map(|_| ())
}

/// What `/mcp` answers a fresh `initialize` with this access Token.
async fn mcp_status(run: &Run, token: &str) -> Result<StatusCode> {
    let res = reqwest::Client::new()
        .post(run.world.server.url("/mcp"))
        .bearer_auth(token)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .body(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "tg-mcp acceptance", "version": "0" },
                },
            })
            .to_string(),
        )
        .send()
        .await?;
    Ok(res.status())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_number_of_connections() {
        assert_eq!(
            super::connections("<p>This server holds <b>2 connections</b> for <b>T</b>.</p>")
                .unwrap(),
            2
        );
        assert_eq!(
            super::connections("<p>This server holds <b>1 connection</b> for").unwrap(),
            1
        );
    }
}
