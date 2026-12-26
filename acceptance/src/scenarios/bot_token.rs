//! `bot-token`: bot tokens (#219, ADR-0012). The test bot's CLI token is
//! pasted on a Connect link's page, never through the agent:
//!
//! - **Guard:** the probe run (`POST /run` of `api.getMe()`) must give the
//!   id in the token's own `app<id>`, and deploy nothing, before the token is
//!   pasted. That the app id is the bot's id is the maintainer's reading of
//!   his own bot, which this checks too. With one secret, nothing tells the
//!   test bot from another bot whose token is set by mistake: accepted,
//!   since the test bot is a throwaway.
//! - a made-up token is refused, and nothing is stored;
//! - the real one, pasted through a `connect_bot` link, shows the bot's
//!   username;
//! - `list_bots` lists it, with no token;
//! - a replace link takes the same token again;
//! - a used link is a bare 404;
//! - `forget_bot` removes it;
//! - revoking the Grant leaves no `bot_tokens` row;
//! - the token, and its secret part, are nowhere in the database (and, at
//!   the run's end, nowhere in the logs either).
//!
//! Refusing another bot's token on replace is the server's own test (a fake
//! Serverless): the Test account has one bot.

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use tg_mcp::serverless::BotToken;

use crate::{
    invariants,
    run::{McpSession, Run, Scenario},
    world::TestBot,
};

pub const SCENARIO: Scenario = Scenario {
    id: "bot-token",
    title: "Bot tokens: a made-up token refused, the test bot's pasted on a one-time page, listed without its token, replaced, forgotten, and erased on revoke",
    run: |run| Box::pin(bot_token(run)),
};

async fn bot_token(run: &mut Run) -> Result<()> {
    let world = run.world.clone();
    let bot = world.bot.as_ref().context(
        "`bot-token` needs the test bot: TG_ACCEPT_BOT_TOKEN (the GitHub environment \
         `acceptance`, or scripts/accept-setup.sh)",
    )?;
    let token = BotToken::parse(&bot.token)
        .map_err(|e| anyhow!("TG_ACCEPT_BOT_TOKEN is not a CLI Access token: {e}"))?;
    let bot_id = token
        .app_number()
        .context("TG_ACCEPT_BOT_TOKEN's app id is too long to be a bot id")?;

    // Guard: getMe is the token's own app id, and the probe deploys nothing.
    let username = guard(bot, &token, bot_id).await?;
    run.passed(format!(
        "guard: the probe run's getMe is the token's app id {bot_id} (@{username}), and leaves the bot's revision as it was"
    ));

    let session = run.login(&["bots"]).await?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    ensure!(
        listed(&session).await?.is_empty(),
        "a new Grant lists bots already"
    );

    // 1. A made-up token is refused, and nothing is stored.
    let link = connect(&session, None).await?;
    let page = http.get(&link).send().await?;
    ensure!(
        page.status() == StatusCode::OK,
        "the Connect link's page answered {}",
        page.status()
    );
    ensure!(
        page.text().await?.contains("Connect a bot"),
        "the Connect link's page isn't the paste form"
    );
    let made_up = made_up_token(&token);
    let (status, body) = paste(&http, &link, &made_up).await?;
    ensure!(
        status == StatusCode::BAD_REQUEST
            && body.contains(
                "Telegram refused this token; copy it again from CLI Access in @BotFather"
            ),
        "a made-up token: {status}, not the refusal"
    );
    ensure!(
        listed(&session).await?.is_empty(),
        "a refused token was stored"
    );
    run.passed("a made-up token of the same app is refused (\"Telegram refused this token…\"); list_bots stays empty");

    // 2. The real token, through the same link (a refused paste doesn't use it up).
    let (status, body) = paste(&http, &link, &bot.token).await?;
    ensure!(
        status == StatusCode::OK && body.contains(&format!("Connected @{username}")),
        "pasting the test bot's token: {status}, without \"Connected @{username}\""
    );
    run.passed(format!(
        "the test bot's token pasted through a connect_bot link: \"Connected @{username}\""
    ));

    // 5. A used link is a bare 404 (GET and POST).
    used_up(&http, &link).await?;

    // 3. list_bots lists it, with no token.
    let bots = session.call("list_bots", json!({})).await?;
    let shown = bots.to_string();
    let list = bots["bots"]
        .as_array()
        .context("list_bots without `bots`")?;
    ensure!(
        list.len() == 1
            && list[0]["bot_id"].as_i64() == Some(bot_id)
            && list[0]["username"].as_str() == Some(username.as_str())
            && list[0]["connected_at"].is_string()
            && list[0]["mini_app_url"].as_str()
                == Some(format!("https://app{bot_id}.tgcloud.ai/").as_str()),
        "list_bots: {list:?}"
    );
    ensure!(
        invariants::find(shown.as_bytes(), &invariants::bot_token(&bot.token)).is_empty(),
        "list_bots shows the token, or its secret part"
    );
    run.passed(
        "list_bots lists the test bot (bot_id, username, mini_app_url, connected_at), and no token",
    );

    // 4. A replace link takes the same bot's token again.
    let replace = connect(&session, Some(bot_id)).await?;
    let (status, body) = paste(&http, &replace, &bot.token).await?;
    ensure!(
        status == StatusCode::OK && body.contains(&format!("Token replaced for @{username}")),
        "a replace with the same token: {status}, without \"Token replaced for @{username}\""
    );
    let bots = listed(&session).await?;
    ensure!(
        bots.len() == 1 && bots[0]["replaced_at"].is_string(),
        "after the replace, list_bots: {bots:?}"
    );
    used_up(&http, &replace).await?;
    run.passed("a replace link with the same token: \"Token replaced\", list_bots shows replaced_at; used, both links are a bare 404");

    // The token is stored sealed: neither it nor its secret part is in the database.
    if let Some(observed) = &world.observed {
        let db = observed
            .db_bytes()
            .context("reading the server's database")?;
        let hits = invariants::find(&db, &invariants::bot_token(&bot.token));
        ensure!(
            hits.is_empty(),
            "the database holds {:?}",
            hits.iter().map(|(label, _)| label).collect::<Vec<_>>()
        );
        ensure!(
            bot_rows(observed).await? == 1,
            "the database has no bot_tokens row for the bot"
        );
        run.passed("database: one bot_tokens row, and neither the token nor its secret part in it");
    }

    // 6. forget_bot removes it.
    let forgotten = session
        .call("forget_bot", json!({ "bot_id": bot_id }))
        .await?;
    ensure!(
        forgotten["status"] == "forgotten",
        "forget_bot answered {forgotten}"
    );
    ensure!(
        listed(&session).await?.is_empty(),
        "forget_bot left the bot listed"
    );
    run.passed("forget_bot: `forgotten`, and list_bots is empty");

    // 7. Connected again, then the Grant revoked: no bot_tokens row is left.
    let again = connect(&session, None).await?;
    let (status, body) = paste(&http, &again, &bot.token).await?;
    ensure!(
        status == StatusCode::OK && body.contains(&format!("Connected @{username}")),
        "connecting again: {status}"
    );
    let open = connect(&session, None).await?;
    drop(session);
    run.revoke_all().await?;
    let observed = world
        .observed
        .as_ref()
        .context("`bot-token` reads the server's database: run it on a server the harness starts, not --target")?;
    ensure!(
        bot_rows(observed).await? == 0,
        "the revoked Grant left bot_tokens rows"
    );
    let gone = http.get(&open).send().await?;
    ensure!(
        gone.status() == StatusCode::NOT_FOUND,
        "a revoked Grant's open link answered {}",
        gone.status()
    );
    run.passed("connected again, then the Grant revoked: no bot_tokens row left, and its open Connect link is a 404");
    Ok(())
}

/// The probe run's getMe is bot `bot_id` (the token's app id), and it
/// changes nothing deployed; the bot's username.
pub(crate) async fn guard(bot: &TestBot, token: &BotToken, bot_id: i64) -> Result<String> {
    let before = bot
        .serverless
        .get(token)
        .await
        .context("guard: GET /get with the test bot's token")?;
    let identity = bot
        .serverless
        .identify(token)
        .await
        .context("guard: the probe run (POST /run of api.getMe())")?;
    if identity.id != bot_id {
        bail!(
            "token's app id {bot_id} doesn't match getMe id {}; nothing was pasted or deployed",
            identity.id
        );
    }
    let after = bot
        .serverless
        .get(token)
        .await
        .context("guard: GET /get after the probe")?;
    ensure!(
        after.revision == before.revision,
        "the probe run moved the test bot's revision from {:?} to {:?}",
        before.revision,
        after.revision
    );
    identity
        .username
        .context("the probe run gave the test bot no username")
}

/// connect_bot's link (`bot_id`: a replace link).
pub(crate) async fn connect(session: &McpSession, bot_id: Option<i64>) -> Result<String> {
    let args = match bot_id {
        Some(id) => json!({ "bot_id": id }),
        None => json!({}),
    };
    let answer = session.call("connect_bot", args).await?;
    ensure!(
        answer["expires_at"].is_string(),
        "connect_bot without expires_at"
    );
    if let Some(id) = bot_id {
        ensure!(
            answer["bot_id"].as_i64() == Some(id),
            "a replace link for another bot: {answer}"
        );
    }
    answer["url"]
        .as_str()
        .map(str::to_string)
        .context("connect_bot without a url")
}

async fn listed(session: &McpSession) -> Result<Vec<Value>> {
    let answer = session.call("list_bots", json!({})).await?;
    answer["bots"]
        .as_array()
        .cloned()
        .context("list_bots without `bots`")
}

/// Pastes `token` on the page of `link`; the status and the page's text,
/// which never holds the token.
pub(crate) async fn paste(
    http: &reqwest::Client,
    link: &str,
    token: &str,
) -> Result<(StatusCode, String)> {
    let body = zeroize::Zeroizing::new(
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("token", token)
            .finish(),
    );
    let response = http
        .post(link)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body.as_str().to_string())
        .send()
        .await
        // reqwest's errors name the URL, never the body.
        .context("posting to the Connect link's page")?;
    let status = response.status();
    Ok((status, response.text().await?))
}

/// A used-up link: GET and POST are a bare 404.
async fn used_up(http: &reqwest::Client, link: &str) -> Result<()> {
    let get = http.get(link).send().await?;
    let status = get.status();
    let body = get.text().await?;
    ensure!(
        status == StatusCode::NOT_FOUND && body.is_empty(),
        "a used link answered {status} with {} bytes",
        body.len()
    );
    let (status, body) = paste(http, link, "app1:x").await?;
    ensure!(
        status == StatusCode::NOT_FOUND && body.is_empty(),
        "a POST to a used link answered {status}"
    );
    Ok(())
}

/// A token of the same app with a random secret: Telegram must refuse it.
fn made_up_token(token: &BotToken) -> String {
    use base64::Engine;
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).expect("OS randomness");
    format!(
        "{}:{}",
        token.app_id(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    )
}

/// How many bot_tokens rows the server's database has.
async fn bot_rows(observed: &crate::invariants::Observed) -> Result<i64> {
    use sqlx::{
        ConnectOptions,
        sqlite::{SqliteConnectOptions, SqliteJournalMode},
    };
    let mut conn = SqliteConnectOptions::new()
        .filename(&observed.db)
        .journal_mode(SqliteJournalMode::Wal)
        .connect()
        .await
        .context("opening the server's database")?;
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM bot_tokens")
        .fetch_one(&mut conn)
        .await
        .context("counting bot_tokens rows")?;
    Ok(n)
}
