//! `/bots/connect/{link}`: the page where the user pastes a bot's CLI token
//! (#219). Plain HTML, a form, no JavaScript, the Consent look. Unknown,
//! expired and used-up links are a bare 404.
//!
//! A paste is checked in order, and nothing is stored before every check
//! passed: the format, then `GET /get` (does Telegram take it?), then the
//! probe run (which bot is it?). A replace link refuses another bot's token
//! and keeps the old one.

use std::sync::Arc;

use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use zeroize::Zeroize;

use super::{
    bot_name,
    links::{LinkView, Taken},
};
use crate::{
    auth::{
        AuthState,
        pages::{esc, page},
        rate_limit::{self, Endpoint},
    },
    serverless::{BotToken, MAX_TOKEN_BYTES, ServerlessError},
    sessions::bots::{BotStoreError, MAX_BOTS_PER_GRANT, Stored, StoredBot},
};

/// What @BotFather calls the place the token is copied from.
const WHERE_FROM: &str = "In @BotFather, pick the bot, open Serverless, then CLI Access, and copy \
                          the token: it starts with <b>app</b>.";

/// `GET` and `POST /bots/connect/{link}`, rate-limited per client IP.
pub fn router(auth: Arc<AuthState>) -> Router {
    Router::new()
        .route(
            "/bots/connect/{link}",
            get(show)
                .post(paste)
                .route_layer(middleware::from_fn_with_state(
                    (auth.clone(), Endpoint::BotConnect),
                    rate_limit::limit,
                )),
        )
        .layer(DefaultBodyLimit::max(4 * 1024))
        .with_state(auth)
}

#[derive(Deserialize)]
struct Paste {
    #[serde(default)]
    token: String,
}

async fn show(State(auth): State<Arc<AuthState>>, Path(link): Path<String>) -> Response {
    let Some(view) = auth.bots.links.view(&link) else {
        return bare(StatusCode::NOT_FOUND);
    };
    let bot = match live(&auth, &view.grant_id, view.replacing).await {
        Ok(bot) => bot,
        Err(response) => return *response,
    };
    form(StatusCode::OK, &link, &view, bot.as_ref(), None)
}

async fn paste(
    State(auth): State<Arc<AuthState>>,
    Path(link): Path<String>,
    Form(mut pasted): Form<Paste>,
) -> Response {
    let token = BotToken::parse(&pasted.token);
    pasted.token.zeroize();
    let Some(view) = auth.bots.links.view(&link) else {
        return bare(StatusCode::NOT_FOUND);
    };
    let lease = match auth.bots.links.take(&link) {
        Taken::Ready(lease) => lease,
        Taken::Gone => return bare(StatusCode::NOT_FOUND),
        Taken::Busy => {
            return page(
                StatusCode::CONFLICT,
                "Checking a token",
                "<h1>Checking a token</h1><p>A token pasted through this link is being checked \
                 right now, in another tab. Wait for it, then reload this page.</p>",
            );
        }
    };
    let old = match live(&auth, &lease.grant_id, lease.replacing).await {
        Ok(bot) => bot,
        Err(response) => return *response,
    };
    let retry = |status, message: String| form(status, &link, &view, old.as_ref(), Some(message));

    // 1. Format.
    let token = match token {
        Ok(token) => token,
        Err(err) => return retry(StatusCode::BAD_REQUEST, esc(&err.to_string())),
    };
    let serverless = auth.bots.serverless();
    // 2. Does Telegram take it?
    if let Err(err) = serverless.get(&token).await {
        let (status, message) = refusal(&err, "check");
        return retry(status, message);
    }
    // 3. Which bot is it?
    let identity = match serverless.identify(&token).await {
        Ok(identity) => identity,
        Err(err) => {
            let (status, message) = refusal(&err, "identify");
            return retry(status, message);
        }
    };
    // 4. Store it.
    let stored = auth
        .vault
        .store_bot_token(
            &lease.grant_id,
            &lease.key,
            &identity,
            &token,
            lease.replacing,
        )
        .await;
    let name = identity
        .username
        .as_deref()
        .map_or_else(|| format!("bot {}", identity.id), |u| format!("@{u}"));
    match stored {
        Ok(outcome) => {
            lease.used();
            let (title, done) = match outcome {
                Stored::Connected => (format!("Connected {name}"), "is connected"),
                Stored::Replaced => (format!("Token replaced for {name}"), "has its new token"),
            };
            page(
                StatusCode::OK,
                &title,
                &format!(
                    "<h1>{}</h1><p>{} {done} (bot id {}). Go back to your chat with the agent: \
                     it can deploy and run this bot now. It never sees the token.</p>\
                     <p class=\"muted\">The token is stored encrypted for this connection only. \
                     Revoking the connection erases it; the bot keeps running in Telegram.</p>",
                    esc(&title),
                    esc(&name),
                    identity.id
                ),
            )
        }
        Err(BotStoreError::WrongBot { .. }) => {
            let kept = old.as_ref().map_or_else(|| "the bot's".into(), bot_name);
            retry(
                StatusCode::BAD_REQUEST,
                format!(
                    "This token belongs to another bot ({}). This link only replaces the token of \
                     {}, which is kept as it was. Paste that bot's token, or ask the agent for a \
                     link to connect a new bot.",
                    esc(&name),
                    esc(&kept)
                ),
            )
        }
        Err(BotStoreError::TooManyBots) => retry(
            StatusCode::BAD_REQUEST,
            format!(
                "This connection has {MAX_BOTS_PER_GRANT} bots already, the most it may have. \
                 Ask the agent to forget one first."
            ),
        ),
        Err(BotStoreError::GrantGone) => {
            auth.bots.links.revoke_grant(&lease.grant_id);
            bare(StatusCode::NOT_FOUND)
        }
        Err(BotStoreError::Vault(err)) => {
            tracing::error!(grant_id = %lease.grant_id, error = %err, "storing a bot token failed");
            retry(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The server couldn't store the token. Nothing was stored; try again.".into(),
            )
        }
    }
}

/// The Grant still exists, and the bot a replace link is for, if any. A
/// gone Grant ends its links: 404.
async fn live(
    auth: &AuthState,
    grant_id: &crate::sessions::GrantId,
    replacing: Option<i64>,
) -> Result<Option<StoredBot>, Box<Response>> {
    match auth.vault.grant_exists(grant_id).await {
        Ok(true) => {}
        Ok(false) => {
            auth.bots.links.revoke_grant(grant_id);
            return Err(Box::new(bare(StatusCode::NOT_FOUND)));
        }
        Err(err) => {
            tracing::error!(error = %err, "checking a connect link's grant failed");
            return Err(Box::new(bare(StatusCode::SERVICE_UNAVAILABLE)));
        }
    }
    let Some(bot_id) = replacing else {
        return Ok(None);
    };
    auth.vault.bot(grant_id, bot_id).await.map_err(|err| {
        tracing::error!(error = %err, "reading a bot failed");
        Box::new(bare(StatusCode::SERVICE_UNAVAILABLE))
    })
}

/// What the page says when Telegram didn't take the token (`step`: check
/// or identify), as HTML.
fn refusal(err: &ServerlessError, step: &str) -> (StatusCode, String) {
    match err {
        ServerlessError::TokenRefused => (
            StatusCode::BAD_REQUEST,
            "Telegram refused this token; copy it again from CLI Access in @BotFather.".into(),
        ),
        ServerlessError::RetryAfter { seconds } => (
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "Telegram asks to wait {seconds} s before more requests for this bot. Nothing was \
                 stored; paste the token again after that."
            ),
        ),
        ServerlessError::Refused { error_type, .. } if step == "check" => (
            StatusCode::BAD_REQUEST,
            format!(
                "Telegram Serverless didn't accept this bot (it answered {}). Nothing was \
                 stored. Where does the bot stand?<ol>\
                 <li><b>Never asked for Serverless:</b> in @BotFather, ask for Telegram \
                 Serverless; that puts you on its wait-list.</li>\
                 <li><b>On the wait-list:</b> wait for @BotFather's message that Serverless is \
                 allowed.</li>\
                 <li><b>Allowed, but off for this bot:</b> in @BotFather, pick the bot and turn \
                 Serverless on.</li>\
                 <li><b>On:</b> copy the token again from CLI Access and paste it here.</li></ol>",
                esc(error_type)
            ),
        ),
        ServerlessError::Refused { error_type, .. } => (
            StatusCode::BAD_GATEWAY,
            format!(
                "Telegram took the token, but didn't let this server find out which bot it is \
                 (it answered {}). Nothing was stored.",
                esc(error_type)
            ),
        ),
        // The reason is this server's own text (which part of the answer it
        // didn't know), never Telegram's: it tells a bug report where to look.
        ServerlessError::Unexpected(reason) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "Telegram Serverless (beta) answered in a way this server doesn't know ({}). \
                 Nothing was stored; try again later.",
                esc(reason)
            ),
        ),
        ServerlessError::RevisionMismatch => (
            StatusCode::BAD_GATEWAY,
            "Telegram Serverless (beta) answered in a way this server doesn't know. Nothing was \
             stored; try again later."
                .into(),
        ),
        ServerlessError::Unreachable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Telegram Serverless can't be reached right now. Nothing was stored; try again in a \
             minute."
                .into(),
        ),
    }
}

/// The form, with `error` (HTML) above it after a failed paste.
fn form(
    status: StatusCode,
    link: &str,
    view: &LinkView,
    replacing: Option<&StoredBot>,
    error: Option<String>,
) -> Response {
    let (title, intro) = match (view.replacing, replacing) {
        (None, _) => (
            "Connect a bot".to_string(),
            "Paste the bot's Telegram Serverless token. The agent you are connecting can then \
             deploy and run that bot."
                .to_string(),
        ),
        (Some(id), bot) => {
            let name = bot.map_or_else(|| format!("bot {id}"), bot_name);
            (
                format!("Replace the token of {name}"),
                format!(
                    "Paste a new token of {}. Only that bot's token is accepted, and the current \
                     one stays until the new one is checked.",
                    esc(&name)
                ),
            )
        }
    };
    let error = error
        .map(|e| format!(r#"<div class="error" role="alert">{e}</div>"#))
        .unwrap_or_default();
    page(
        status,
        &title,
        &format!(
            r#"<h1>{title_html}</h1>
<p>{intro}</p>
{error}<form method="post" action="/bots/connect/{link}">
  <label for="token">CLI Access token</label>
  <input id="token" name="token" type="password" autocomplete="off" spellcheck="false" maxlength="{MAX_TOKEN_BYTES}" placeholder="app123456:…" required autofocus>
  <p class="muted">{WHERE_FROM}</p>
  <p class="muted">It is checked with Telegram, stored encrypted for this connection only, and never shown to the agent. Never paste it in the chat. This link works once, until {expires}.</p>
  <div class="row">
    <button type="submit" class="primary">Connect</button>
  </div>
</form>"#,
            title_html = esc(&title),
            link = esc(link),
            expires = esc(&view.expires_at),
        ),
    )
}

/// A status with no detail, never cached.
fn bare(status: StatusCode) -> Response {
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
    )
        .into_response()
}
