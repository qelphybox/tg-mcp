//! The bot tools (#213), under the `bots` Scope (ADR-0012), beta: the bots
//! the user connects with each bot's Serverless CLI token, pasted on a
//! one-time page and never seen by the agent. `connect_bot`, `list_bots`
//! and `forget_bot` (#219); deploying and running them follow in #220.

use rmcp::{
    ErrorData,
    handler::server::{
        tool::Extension,
        wrapper::{Json, Parameters},
    },
    schemars, tool, tool_router,
};
use serde::{Deserialize, Serialize};

use super::{TgMcp, caller};
use crate::{
    bots::Bots,
    sessions::{SessionKey, bots::MAX_BOTS_PER_GRANT},
};

/// A bot id: a Telegram user id.
const MAX_BOT_ID: i64 = 1 << 53;
/// Longest Connect link URL: the public URL, then 50 characters.
const MAX_URL_CHARS: usize = 400;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConnectBotParams {
    /// Replace the token of this connected bot (its `bot_id` from
    /// list_bots). Leave it out to connect a new bot.
    #[schemars(range(min = 1, max = MAX_BOT_ID))]
    pub bot_id: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ForgetBotParams {
    /// The bot to forget, its `bot_id` from list_bots.
    #[schemars(range(min = 1, max = MAX_BOT_ID))]
    pub bot_id: i64,
}

/// connect_bot's answer: a link for the user, never a token.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ConnectLinkResult {
    /// The one-time page where the user pastes the bot's token. Give it to
    /// the user to open in a browser; don't open it yourself.
    #[schemars(length(max = MAX_URL_CHARS))]
    pub url: String,
    /// When the link stops working (UTC).
    #[schemars(length(max = 32))]
    pub expires_at: String,
    /// Only for a replace link: the bot whose token it replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 64))]
    pub username: Option<String>,
}

/// A connected bot, without its token.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ConnectedBot {
    pub bot_id: i64,
    /// Without `@`; `https://t.me/<username>` opens it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 64))]
    pub username: Option<String>,
    /// When the user first pasted its token here (UTC).
    #[schemars(length(max = 32))]
    pub connected_at: String,
    /// When its token was last replaced (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 32))]
    pub replaced_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct BotList {
    /// Oldest first.
    #[schemars(length(max = MAX_BOTS_PER_GRANT))]
    pub bots: Vec<ConnectedBot>,
}

/// What forget_bot did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgetStatus {
    /// Its token is deleted from this server; the bot keeps running.
    Forgotten,
    /// This connection had no such bot.
    NotConnected,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ForgetBotResult {
    pub status: ForgetStatus,
    pub bot_id: i64,
}

/// The tools of the `bots` Scope.
#[tool_router(router = bot_tools, vis = "pub(super)")]
impl TgMcp {
    #[tool(
        title = "Connect bot",
        description = "Beta (Telegram Serverless). Get a one-time link where the user pastes a \
bot's Telegram Serverless token, so this connection can later deploy and run that bot. You never \
see the token: never ask for it in the chat, and if the user pastes one there, tell them to \
revoke it in @BotFather. First tell the user to create the bot in @BotFather (or pick one), turn \
on Serverless for it and copy the token from CLI Access; if @BotFather offers no Serverless, they \
ask for it there and wait on its wait-list. Then give them `url` to open in their browser; it \
works once, for 15 minutes (`expires_at`), and at most 3 are open at a time. The page checks the \
token with Telegram and shows which bot it is; afterwards list_bots shows the bot. With `bot_id` \
(from list_bots) the link replaces that bot's token instead: only a token of the same bot is \
accepted, and the old one stays until the new one is checked. At most 10 bots per connection.",
        annotations(
            title = "Connect bot",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn connect_bot(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<ConnectBotParams>,
    ) -> Result<Json<ConnectLinkResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let caller = caller(&parts)?;
        let (bots, key) = self.bot_access(caller.session_key.as_ref())?;
        let vault = bots.vault();
        let replacing = match params.bot_id {
            Some(id) => {
                let bot = vault
                    .bot(&caller.grant_id, id)
                    .await
                    .map_err(internal)?
                    .ok_or_else(|| {
                        invalid(format!(
                            "bot {id} is not connected to this connection; list_bots shows the \
                             connected ones, and connect_bot without bot_id connects a new one"
                        ))
                    })?;
                Some(bot)
            }
            None => {
                let count = vault
                    .list_bots(&caller.grant_id)
                    .await
                    .map_err(internal)?
                    .len();
                if count >= MAX_BOTS_PER_GRANT {
                    return Err(invalid(format!(
                        "this connection has {MAX_BOTS_PER_GRANT} bots, the most it may have; \
                         forget_bot one first, or pass bot_id to replace a token"
                    )));
                }
                None
            }
        };
        let link = bots
            .links
            .issue(&caller.grant_id, key, replacing.as_ref().map(|b| b.bot_id))
            .map_err(|err| invalid(err.to_string()))?;
        Ok(Json(ConnectLinkResult {
            url: link.url,
            expires_at: link.expires_at,
            bot_id: replacing.as_ref().map(|b| b.bot_id),
            username: replacing.and_then(|b| b.username),
        }))
    }

    #[tool(
        title = "List bots",
        description = "Beta (Telegram Serverless). The bots this connection holds a token for, \
oldest first: each one's `bot_id`, `username` (https://t.me/<username> opens it), when it was \
connected and when its token was last replaced (UTC). No token, nothing from Telegram: a bot \
listed here may have had its token revoked in @BotFather since. At most 10.",
        annotations(
            title = "List bots",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_bots(
        &self,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<BotList>, ErrorData> {
        let caller = caller(&parts)?;
        let (bots, _) = self.bot_access(caller.session_key.as_ref())?;
        let listed = bots
            .vault()
            .list_bots(&caller.grant_id)
            .await
            .map_err(internal)?;
        Ok(Json(BotList {
            bots: listed
                .into_iter()
                .take(MAX_BOTS_PER_GRANT)
                .map(|b| ConnectedBot {
                    bot_id: b.bot_id,
                    username: b.username,
                    connected_at: rfc3339(b.connected_at),
                    replaced_at: b.replaced_at.map(rfc3339),
                })
                .collect(),
        }))
    }

    #[tool(
        title = "Forget bot",
        description = "Beta (Telegram Serverless). Delete this connection's token of a bot \
(`bot_id` from list_bots), and any open link replacing it. The bot keeps running in Telegram as \
deployed; only this connection can no longer deploy or run it. Connecting it again takes a new \
paste through connect_bot. Returns `forgotten`, or `not_connected` when there was no such bot.",
        annotations(
            title = "Forget bot",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn forget_bot(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<ForgetBotParams>,
    ) -> Result<Json<ForgetBotResult>, ErrorData> {
        let caller = caller(&parts)?;
        let (bots, _) = self.bot_access(caller.session_key.as_ref())?;
        let forgotten = bots
            .vault()
            .forget_bot(&caller.grant_id, params.bot_id)
            .await
            .map_err(internal)?;
        bots.links.forget_bot(&caller.grant_id, params.bot_id);
        Ok(Json(ForgetBotResult {
            status: if forgotten {
                ForgetStatus::Forgotten
            } else {
                ForgetStatus::NotConnected
            },
            bot_id: params.bot_id,
        }))
    }
}

impl TgMcp {
    /// The server's bots and the caller's Session key: both are there on
    /// every `/mcp` request.
    fn bot_access<'a>(
        &'a self,
        key: Option<&'a SessionKey>,
    ) -> Result<(&'a Bots, &'a SessionKey), ErrorData> {
        match (self.bots.as_deref(), key) {
            (Some(bots), Some(key)) => Ok((bots, key)),
            _ => Err(ErrorData::internal_error(
                "bot tools are not set up on this server",
                None,
            )),
        }
    }
}

fn internal(err: crate::sessions::VaultError) -> ErrorData {
    tracing::error!(error = %err, "bot tool: vault failed");
    ErrorData::internal_error("the server's database failed; try again", None)
}

/// Unix seconds as RFC 3339 UTC.
fn rfc3339(unix: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}
