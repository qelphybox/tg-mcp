//! `s58`: acceptance §58 (ADR-0008), what the server shows of it. The
//! confirmation page is gone and unlimited; Consent offers no "without
//! asking me", says messages go out at once and sets no cookie when allowing.
//! That a send Grant sends at once is `s56`'s step 2.

use anyhow::{Result, ensure};
use reqwest::StatusCode;

use crate::{
    login::LoginFlow,
    run::{Run, Scenario},
    world::Who,
};

pub const SCENARIO: Scenario = Scenario {
    id: "s58",
    title: "No confirmation page: /confirm is gone, Consent offers no \"without asking me\" and sets no cookie",
    run: |run| Box::pin(s58(run)),
};

/// A confirmation id as 0.2.0 issued them (43 base64url characters).
const OLD_ID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

async fn s58(run: &mut Run) -> Result<()> {
    // 1. The page is gone, and nothing rate-limits guesses at it any more.
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let url = run.world.server.url(&format!("/confirm/{OLD_ID}"));
    let get = http.get(&url).send().await?.status();
    let post = http
        .post(&url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body("csrf=x&decision=send")
        .send()
        .await?
        .status();
    ensure!(
        get == StatusCode::NOT_FOUND && post == StatusCode::NOT_FOUND,
        "/confirm/… answered {get} to GET and {post} to POST"
    );
    let mut statuses = Vec::new();
    for i in 1..=15 {
        let url = run.world.server.url(&format!("/confirm/guess{i}"));
        statuses.push(http.get(&url).send().await?.status().as_u16());
    }
    ensure!(
        statuses.iter().all(|s| *s == 404),
        "fifteen guesses at /confirm answered {statuses:?}"
    );
    run.passed("/confirm/… answers 404 to GET and POST, fifteen times in a row with no 429");

    // 2. Consent: no "without asking me", "at once" under the switch, no cookie.
    let mut flow = LoginFlow::start(&run.world, &["write"]).await?;
    flow.wait_logged_in(&run.world, Who::TestAccount).await?;
    let consent = flow.consent_page().await?;
    ensure!(
        consent.contains(
            "Its messages go out at once, as you, to any chat or person it can name. Whether you are asked first is up to the app."
        ),
        "the Consent page doesn't say messages go out at once"
    );
    ensure!(
        !consent.contains("without asking") && !consent.to_lowercase().contains("confirm"),
        "the Consent page still offers to send without asking, or mentions confirming"
    );
    let code = flow.allow(&consent, &["write"]).await?;
    let cookies = flow.consent_set_cookies.lock().unwrap().clone();
    ensure!(
        cookies.is_empty(),
        "allowing set cookies: {:?}",
        cookies
            .iter()
            .map(|c| c.split('=').next().unwrap_or_default())
            .collect::<Vec<_>>()
    );
    let grant = flow.token(&code).await?;
    ensure!(
        grant.scope == "read write",
        "Consent granted `{}`",
        grant.scope
    );
    run.open_session(Who::TestAccount, grant).await?;
    run.passed("Consent: no \"without asking me\", \"at once\" under the write switch, nothing about confirming; Allow sets no cookie");

    // 6. None of the old log lines.
    if let Some(log) = super::util::server_log(run)? {
        for old in ["pending send", "auto-send", "auto_send", "confirmation"] {
            ensure!(!log.contains(old), "the server still logs {old:?}");
        }
        run.passed(
            "the server's log has no \"pending send\", \"auto-send\" or \"confirmation\" line",
        );
    }
    Ok(())
}
