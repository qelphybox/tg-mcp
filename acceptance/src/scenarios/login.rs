//! `login`: the Login flow end to end, the Driver accepting the QR, the Cloud
//! password typed, Consent offering checkboxes with only Read ticked
//! (ADR-0012), and `whoami` answering as the Test account (acceptance §1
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
    title: "Log in through the QR, the Cloud password and Consent (only Read ticked by default); whoami is the Test account",
    run: |run| Box::pin(login(run)),
};

async fn login(run: &mut Run) -> Result<()> {
    // Consent: Read ticked and disabled, Drafts, Bots and Write unticked
    // though the client asked for every Scope, as clients do; Allow left as
    // served grants `read`.
    let mut flow = LoginFlow::start(&run.world, &["draft", "bots", "write"]).await?;
    flow.wait_logged_in(&run.world, Who::TestAccount).await?;
    let consent = flow.consent_page().await?;
    let form = Form::find(&consent, &format!("{}/consent", flow.login_path))?;
    let boxes = form.checkboxes("scope");
    ensure!(
        boxes
            == [
                ("draft".to_string(), false),
                ("bots".to_string(), false),
                ("write".to_string(), false),
            ],
        "Consent offers {boxes:?}, not Drafts / Bots / Write unticked"
    );
    let read = form
        .controls
        .iter()
        .filter(|c| c.kind == "checkbox" && c.disabled)
        .collect::<Vec<_>>();
    ensure!(
        read.len() == 1 && read[0].checked && read[0].name.is_none(),
        "Consent's Read box is not one ticked, disabled box: {read:?}"
    );
    ensure!(
        form.radios("scope").is_empty(),
        "Consent still has a scope radio button"
    );
    let code = flow.allow(&consent, &[]).await?;
    let grant = flow.token(&code).await?;
    ensure!(
        grant.scope == "read",
        "a Consent left as served granted `{}`",
        grant.scope
    );
    run.passed("Consent: Read ticked and disabled, Drafts, Bots and Write unticked though the client asked for them; left so, it grants `read`");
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
