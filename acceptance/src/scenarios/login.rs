//! `login`: the Login flow end to end, the Driver accepting the QR, the Cloud
//! password typed, Consent offering three levels with Read only selected
//! (ADR-0011), and `whoami` answering as the Test account (acceptance §1
//! without the stopwatch, and §2).

use anyhow::{Result, ensure};
use serde_json::json;

use crate::{
    forms::Form,
    login::LoginFlow,
    run::{Run, Scenario},
    world::Who,
};

pub const SCENARIO: Scenario = Scenario {
    id: "login",
    title: "Log in through the QR, the Cloud password and Consent (Read only by default); whoami is the Test account",
    run: |run| Box::pin(login(run)),
};

async fn login(run: &mut Run) -> Result<()> {
    // Consent: three radio buttons, Read only selected though the client
    // asked for every Scope, as clients do; Allow left as served grants `read`.
    let mut flow = LoginFlow::start(&run.world, &["draft", "write"]).await?;
    flow.wait_logged_in(&run.world, Who::TestAccount).await?;
    let consent = flow.consent_page().await?;
    let form = Form::find(&consent, &format!("{}/consent", flow.login_path))?;
    let levels = form.radios("scope");
    ensure!(
        levels
            == [
                ("read".to_string(), true),
                ("draft".to_string(), false),
                ("write".to_string(), false),
            ],
        "Consent offers {levels:?}, not Read only / Drafts / Write with Read only selected"
    );
    ensure!(
        form.checkboxes("scope").is_empty(),
        "Consent still has a scope checkbox"
    );
    let code = flow.allow(&consent, &[]).await?;
    let grant = flow.token(&code).await?;
    ensure!(
        grant.scope == "read",
        "a read-only Consent granted `{}`",
        grant.scope
    );
    run.passed("Consent: three radio buttons, Read only selected though the client asked for draft and write; left so, it grants `read`");
    let session = run.open_session(Who::TestAccount, grant).await?;
    let tools = session.tools().await?;
    ensure!(
        tools.iter().any(|t| t == "whoami") && !tools.iter().any(|t| t == "save_draft"),
        "a read-only Grant lists {tools:?}"
    );
    run.passed("a read-only Grant lists whoami and no write tool");
    let chats = session.call("list_chats", json!({ "limit": 3 })).await?;
    ensure!(
        chats["chats"].is_array(),
        "list_chats answered without a chat list"
    );
    run.passed("list_chats answers");
    Ok(())
}
