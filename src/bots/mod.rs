//! Bots on Telegram Serverless (#213), beta: the bot tokens a Grant holds
//! (#219). The user pastes each bot's CLI token on a one-time page
//! ([`links`], [`page`]), never in the chat with the agent; it is checked
//! with Telegram, sealed with the Grant's Session key and stored per Grant
//! ([`crate::sessions::bots`]). The agent lists, connects and forgets bots,
//! and never sees a token.

pub mod links;
mod page;

use std::sync::Arc;

use self::links::ConnectLinks;
pub use self::page::router;
use crate::{
    serverless::Serverless,
    sessions::{GrantId, SessionKey, Vault, bots::StoredBot},
};

/// What the bot tools and the paste page share: one per server.
pub struct Bots {
    pub links: ConnectLinks,
    serverless: Serverless,
    vault: Arc<Vault>,
}

impl Bots {
    pub fn new(base_url: &str, vault: Arc<Vault>, serverless: Serverless) -> Self {
        Self {
            links: ConnectLinks::new(base_url),
            serverless,
            vault,
        }
    }

    pub fn serverless(&self) -> &Serverless {
        &self.serverless
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// What a tool answers when Telegram refuses a stored token (401/403):
    /// the token is dead, and a fresh replace link for that bot.
    pub fn token_revoked(&self, grant_id: &GrantId, key: &SessionKey, bot: &StoredBot) -> String {
        let name = bot_name(bot);
        tracing::warn!(grant_id = %grant_id, bot_id = bot.bot_id, app_id = %bot.app_id, "stored bot token refused");
        match self.links.issue(grant_id, key, Some(bot.bot_id)) {
            Ok(link) => format!(
                "The token of {name} was revoked: Telegram refuses it. Ask the user to paste a new \
                 one, copied from CLI Access in @BotFather, at {} (one use, until {}). Never ask \
                 for the token in the chat.",
                link.url, link.expires_at
            ),
            Err(_) => format!(
                "The token of {name} was revoked: Telegram refuses it. Ask the user to paste a new \
                 one through a link from connect_bot with bot_id {}; 3 links are open already, so \
                 call it once one has expired or been used.",
                bot.bot_id
            ),
        }
    }
}

/// `@username`, or `bot <id>` when it has none.
pub fn bot_name(bot: &StoredBot) -> String {
    match &bot.username {
        Some(name) => format!("@{name}"),
        None => format!("bot {}", bot.bot_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{GrantId, SessionKey, TokenTtl};

    #[tokio::test]
    async fn a_dead_token_answers_with_a_fresh_replace_link() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(
            Vault::open_path(&dir.path().join("v.db"), TokenTtl::default())
                .await
                .unwrap(),
        );
        let bots = Bots::new(
            "https://tg.example.com",
            vault,
            Serverless::local("http://127.0.0.1:9").unwrap(),
        );
        let grant = GrantId::from("g".to_string());
        let key = SessionKey::random();
        let bot = StoredBot {
            bot_id: 42,
            app_id: "app42".into(),
            username: Some("padel_bot".into()),
            connected_at: 0,
            replaced_at: None,
        };
        let answer = bots.token_revoked(&grant, &key, &bot);
        assert!(
            answer.starts_with("The token of @padel_bot was revoked"),
            "{answer}"
        );
        assert!(
            answer.contains("https://tg.example.com/bots/connect/"),
            "{answer}"
        );
        let link = answer
            .split_whitespace()
            .find(|w| w.starts_with("https://"))
            .unwrap();
        let secret = link.rsplit('/').next().unwrap();
        assert_eq!(bots.links.view(secret).unwrap().replacing, Some(42));
    }
}
