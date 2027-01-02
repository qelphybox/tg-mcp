//! `write`: the `write` Scope (ADR-0011, ADR-0012, #151). Consent offers
//! Drafts, Bots and Write as boxes, none ticked when the page opens even though
//! the client asks for `write`; a `write` Grant sends, reacts and marks read in
//! A, the chat with the Peer, and the Driver and the Peer see it; a read
//! Grant lists no write tool, is refused every one naming the Scope it
//! needs, and A doesn't change.
//!
//! A send to a user the Account has no dialog with is not here: the Test
//! account has no such stranger to write to without risking its standing
//! (ADR-0010). `tests/send_message.rs` covers it on the fake Telegram.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::util::{latest, messages_from, stops_everything};
use crate::{
    fixtures::Fixtures,
    forms::Form,
    login::LoginFlow,
    run::{Run, Scenario},
    world::{PeerPlace, Who},
};

pub const SCENARIO: Scenario = Scenario {
    id: "write",
    title: "Write: Consent offers Drafts / Bots / Write unticked; a write Grant sends, reacts and marks read in A; a read Grant is refused every write tool",
    run: |run| Box::pin(write_cleaning_up(run)),
};

/// Every tool of the `write` Scope.
const WRITE_TOOLS: [&str; 11] = [
    "save_draft",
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

/// What the run changed in A, undone at the end.
#[derive(Default)]
struct Undo {
    a: String,
    /// The message the run sent.
    sent: Option<i64>,
    /// The Peer's message, by id.
    posted: Option<i32>,
}

async fn write_cleaning_up(run: &mut Run) -> Result<()> {
    let mut undo = Undo::default();
    let result = write(run, &mut undo).await;
    if result.as_ref().err().is_none_or(|e| !stops_everything(e)) {
        let mut notes = Vec::new();
        if let Some(id) = undo.sent
            && let Err(e) = run.world.driver.delete_message(&undo.a, id).await
        {
            notes.push(format!("deleting message {id}: {e:#}"));
        }
        if let Some(id) = undo.posted
            && let Err(e) = run
                .world
                .peer
                .delete_posts(run.world.test_account, PeerPlace::A, &[id])
                .await
        {
            notes.push(format!("deleting the Peer's message: {e:#}"));
        }
        if result.is_ok() {
            ensure!(notes.is_empty(), "cleaning up: {}", notes.join("; "));
            run.passed("cleaned up: the run's message and the Peer's deleted");
        }
    }
    result
}

async fn write(run: &mut Run, undo: &mut Undo) -> Result<()> {
    let peer = run.world.peer_account;

    // 1. Consent: three boxes besides Read, none ticked, though the client asked for `write`.
    let mut flow = LoginFlow::start(&run.world, &["write"]).await?;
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
    ensure!(
        !consent.contains("consent/chats") && !consent.contains(r#"name="chat""#),
        "Consent still has a chat picker"
    );
    let code = flow.allow(&consent, &["write"]).await?;
    let grant = flow.token(&code).await?;
    ensure!(
        grant.scope == "read write",
        "Consent granted `{}`",
        grant.scope
    );
    let writer = run.open_session(Who::TestAccount, grant).await?;
    let tools = writer.tools().await?;
    ensure!(
        WRITE_TOOLS.iter().all(|t| tools.iter().any(|l| l == t)),
        "a write Grant lists {tools:?}"
    );
    run.passed("Consent: Drafts / Bots / Write unticked though the client asked for write, no chat picker; Write ticked grants `read write`, which lists every write tool");

    // 2. A read Grant: no write tool listed, each refused naming the Scope it needs, A unchanged.
    let reader = run.login(&[]).await?;
    let fixtures = Fixtures::resolve(&reader, peer).await?;
    let a = fixtures.a.clone();
    undo.a = a.clone();
    let tools = reader.tools().await?;
    ensure!(
        !tools.iter().any(|t| WRITE_TOOLS.contains(&t.as_str())),
        "a read Grant lists {tools:?}"
    );
    let newest = *latest(&reader, &a, 1)
        .await?
        .first()
        .context("A has no message")?;
    let draft = run.world.driver.draft(&a, None).await?;
    let read = run.world.driver.read_state(&a, None).await?;
    let reaction = run.world.driver.my_reaction(&a, newest).await?;
    for (tool, args) in [
        (
            "save_draft",
            json!({ "chat_id": a, "text": run.mark("§write refused draft") }),
        ),
        (
            "send_message",
            json!({ "chat_id": a, "text": run.mark("§write refused send") }),
        ),
        (
            "react",
            json!({ "chat_id": a, "message_id": newest, "emoji": "👍" }),
        ),
        ("mark_read", json!({ "chat_id": a })),
    ] {
        let scope = if tool == "save_draft" {
            "draft"
        } else {
            "write"
        };
        match reader.try_call(tool, args).await? {
            Err(message) if message.contains(&format!("{tool} needs the `{scope}` Scope")) => {}
            other => anyhow::bail!("{tool} from a read Grant: {other:?}"),
        }
    }
    ensure!(
        latest(&reader, &a, 1).await?.first() == Some(&newest),
        "a refused write put a message in A"
    );
    ensure!(
        run.world.driver.draft(&a, None).await? == draft,
        "a refused save_draft changed A's Draft"
    );
    ensure!(
        run.world.driver.read_state(&a, None).await?.up_to == read.up_to,
        "a refused mark_read moved A's read marker"
    );
    ensure!(
        run.world.driver.my_reaction(&a, newest).await? == reaction,
        "a refused react changed the reaction on {newest}"
    );
    run.passed("a read Grant lists no write tool; save_draft, send_message, react and mark_read are each refused naming the Scope it needs (`draft`, `write`); A unchanged");

    // 3. The write Grant in A: send, react on the Peer's message, mark read.
    undo.posted = run
        .world
        .peer
        .post(
            run.world.test_account,
            PeerPlace::A,
            &run.mark("§write react to me"),
        )
        .await?;
    let theirs = *messages_from(&writer, &a, peer, None, 20)
        .await?
        .first()
        .context("no message from the Peer in A")?;

    let text = run.mark("§write sent");
    let sent = writer
        .call(
            "send_message",
            json!({ "chat_id": a, "text": text, "format": "plain" }),
        )
        .await?;
    ensure!(sent["status"] == "sent", "send_message answered {sent}");
    let id = sent["message_id"]
        .as_i64()
        .context("send_message gave no message_id")?;
    undo.sent = Some(id);
    let held = run
        .world
        .driver
        .message(&a, id)
        .await?
        .with_context(|| format!("Telegram holds no message {id} in A"))?;
    ensure!(
        held.text == text,
        "Telegram holds {}",
        run.describe(&held.text)
    );
    let mut got = false;
    for _ in 0..10 {
        got = run
            .world
            .peer
            .received_from_test_account(run.world.test_account, &text)
            .await?;
        if got {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    ensure!(got, "the Peer never got message {id}");

    let set = writer
        .call(
            "react",
            json!({ "chat_id": a, "message_id": theirs, "emoji": "👍" }),
        )
        .await?;
    ensure!(set["status"] == "set", "react 👍 answered {set}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    ensure!(
        run.world.driver.my_reaction(&a, theirs).await?.as_deref() == Some("👍"),
        "Telegram doesn't hold the 👍 on {theirs}"
    );
    writer
        .call(
            "react",
            json!({ "chat_id": a, "message_id": theirs, "emoji": Value::Null }),
        )
        .await?;

    let marked = writer.call("mark_read", json!({ "chat_id": a })).await?;
    ensure!(
        marked == json!({ "chat_id": a }),
        "mark_read answered {marked}"
    );
    let state = run.world.driver.read_state(&a, None).await?;
    ensure!(
        i64::from(state.up_to) >= theirs,
        "after mark_read, A is read up to {}, not {theirs}",
        state.up_to
    );
    run.passed("a write Grant in A: send_message arrives (the Driver holds it, the Peer got it), react 👍 on the Peer's message as Telegram holds it (removed again), mark_read reads A to the latest");
    Ok(())
}
