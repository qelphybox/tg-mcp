//! A Grant's bot tokens (#213 decision 7, ADR-0012): one row per connected
//! bot, the Serverless CLI token sealed with the Grant's Session key and
//! bound to the Grant and the bot (`tg-mcp/bot-token/v1:<grant>:<bot>`). A
//! database dump opens none of them. Deleting the Grant (revoke, `/forget`,
//! the expiry purge) erases them through `ON DELETE CASCADE`.

use super::{GrantId, SessionKey, Vault, VaultError, crypto};
use crate::serverless::{BotIdentity, BotToken};

/// Bots one Grant may connect.
pub const MAX_BOTS_PER_GRANT: usize = 10;
const BOT_TOKEN_AAD: &[u8] = b"tg-mcp/bot-token/v1:";

/// A connected bot as the agent may see it: no token, nothing sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBot {
    pub bot_id: i64,
    /// `app<id>`, the token's public part.
    pub app_id: String,
    pub username: Option<String>,
    /// Unix seconds.
    pub connected_at: i64,
    /// When its token was last replaced, Unix seconds.
    pub replaced_at: Option<i64>,
}

/// What storing a token did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// A bot this Grant didn't have.
    Connected,
    /// The bot's earlier token is overwritten.
    Replaced,
}

#[derive(Debug, thiserror::Error)]
pub enum BotStoreError {
    /// The Grant has [`MAX_BOTS_PER_GRANT`] bots already.
    #[error("this connection has {MAX_BOTS_PER_GRANT} bots already")]
    TooManyBots,
    /// A replace got another bot's token: the stored one stays.
    #[error("the token is bot {found}'s, not bot {expected}'s")]
    WrongBot { expected: i64, found: i64 },
    /// The Grant is gone (revoked or expired) since the link was made.
    #[error("the connection is gone")]
    GrantGone,
    #[error(transparent)]
    Vault(#[from] VaultError),
}

impl From<sqlx::Error> for BotStoreError {
    fn from(err: sqlx::Error) -> Self {
        Self::Vault(err.into())
    }
}

type Row = (i64, String, Option<String>, i64, Option<i64>);
/// A [`Row`] and its sealed token.
type SealedRow = (i64, String, Option<String>, i64, Option<i64>, Vec<u8>);

fn stored((bot_id, app_id, username, connected_at, replaced_at): Row) -> StoredBot {
    StoredBot {
        bot_id,
        app_id,
        username,
        connected_at,
        replaced_at,
    }
}

impl Vault {
    /// The Grant's bots, oldest first. Opens nothing.
    pub async fn list_bots(&self, grant_id: &GrantId) -> Result<Vec<StoredBot>, VaultError> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT bot_id, app_id, username, created_at, replaced_at FROM bot_tokens
             WHERE grant_id = ? ORDER BY created_at, bot_id",
        )
        .bind(grant_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(stored).collect())
    }

    /// One of the Grant's bots, if connected. Opens nothing.
    pub async fn bot(
        &self,
        grant_id: &GrantId,
        bot_id: i64,
    ) -> Result<Option<StoredBot>, VaultError> {
        let row: Option<Row> = sqlx::query_as(
            "SELECT bot_id, app_id, username, created_at, replaced_at FROM bot_tokens
             WHERE grant_id = ? AND bot_id = ?",
        )
        .bind(grant_id.as_str())
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(stored))
    }

    /// Seal `token`, checked against Telegram as bot `identity`, for the
    /// Grant. `replacing`: the bot a replace link is for; another bot's token
    /// is [`BotStoreError::WrongBot`] and the stored one stays. A bot the
    /// Grant has already gets its token overwritten either way.
    pub async fn store_bot_token(
        &self,
        grant_id: &GrantId,
        key: &SessionKey,
        identity: &BotIdentity,
        token: &BotToken,
        replacing: Option<i64>,
    ) -> Result<Stored, BotStoreError> {
        if let Some(expected) = replacing
            && expected != identity.id
        {
            return Err(BotStoreError::WrongBot {
                expected,
                found: identity.id,
            });
        }
        let sealed = crypto::seal(
            &key.0,
            token.expose().as_bytes(),
            &bot_token_aad(grant_id, identity.id),
        );
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        let grant: Option<i64> = sqlx::query_scalar("SELECT 1 FROM grants WHERE id = ?")
            .bind(grant_id.as_str())
            .fetch_optional(&mut *tx)
            .await?;
        if grant.is_none() {
            return Err(BotStoreError::GrantGone);
        }
        let updated = sqlx::query(
            "UPDATE bot_tokens SET app_id = ?, username = ?, sealed_token = ?, replaced_at = ?
             WHERE grant_id = ? AND bot_id = ?",
        )
        .bind(token.app_id())
        .bind(identity.username.as_deref())
        .bind(&sealed)
        .bind(now)
        .bind(grant_id.as_str())
        .bind(identity.id)
        .execute(&mut *tx)
        .await?;
        let outcome = if updated.rows_affected() == 1 {
            Stored::Replaced
        } else {
            let (count,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM bot_tokens WHERE grant_id = ?")
                    .bind(grant_id.as_str())
                    .fetch_one(&mut *tx)
                    .await?;
            if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_BOTS_PER_GRANT {
                return Err(BotStoreError::TooManyBots);
            }
            sqlx::query(
                "INSERT INTO bot_tokens (grant_id, bot_id, app_id, username, sealed_token, created_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(grant_id.as_str())
            .bind(identity.id)
            .bind(token.app_id())
            .bind(identity.username.as_deref())
            .bind(&sealed)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            Stored::Connected
        };
        tx.commit().await?;
        tracing::info!(
            grant_id = %grant_id,
            bot_id = identity.id,
            app_id = token.app_id(),
            token_bytes = token.expose().len(),
            replaced = outcome == Stored::Replaced,
            "bot token stored"
        );
        Ok(outcome)
    }

    /// The bot's token, unsealed with the Grant's Session key, if connected.
    pub async fn open_bot_token(
        &self,
        grant_id: &GrantId,
        key: &SessionKey,
        bot_id: i64,
    ) -> Result<Option<(StoredBot, BotToken)>, VaultError> {
        let row: Option<SealedRow> = sqlx::query_as(
            "SELECT bot_id, app_id, username, created_at, replaced_at, sealed_token FROM bot_tokens
                 WHERE grant_id = ? AND bot_id = ?",
        )
        .bind(grant_id.as_str())
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((bot_id, app_id, username, connected_at, replaced_at, sealed)) = row else {
            return Ok(None);
        };
        let corrupt = || VaultError::Corrupt {
            token_id: format!("bot {bot_id}"),
        };
        let plain =
            crypto::open(&key.0, &sealed, &bot_token_aad(grant_id, bot_id)).ok_or_else(corrupt)?;
        let token = std::str::from_utf8(&plain)
            .ok()
            .and_then(|t| BotToken::parse(t).ok())
            .ok_or_else(corrupt)?;
        Ok(Some((
            stored((bot_id, app_id, username, connected_at, replaced_at)),
            token,
        )))
    }

    /// Delete the Grant's row for the bot; true if there was one. The bot
    /// keeps running in Telegram.
    pub async fn forget_bot(&self, grant_id: &GrantId, bot_id: i64) -> Result<bool, VaultError> {
        let done = sqlx::query("DELETE FROM bot_tokens WHERE grant_id = ? AND bot_id = ?")
            .bind(grant_id.as_str())
            .bind(bot_id)
            .execute(&self.pool)
            .await?;
        let forgotten = done.rows_affected() > 0;
        if forgotten {
            tracing::info!(grant_id = %grant_id, bot_id, "bot forgotten");
        }
        Ok(forgotten)
    }
}

fn bot_token_aad(grant_id: &GrantId, bot_id: i64) -> Vec<u8> {
    [
        BOT_TOKEN_AAD,
        grant_id.as_str().as_bytes(),
        b":",
        bot_id.to_string().as_bytes(),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::TokenTtl;

    const TOKEN: &str = "app31:the-secret-part-of-bot-thirty-one";

    async fn vault() -> (Vault, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open_path(&dir.path().join("v.db"), TokenTtl::default())
            .await
            .unwrap();
        (vault, dir)
    }

    fn bot(id: i64) -> BotIdentity {
        BotIdentity {
            id,
            username: Some(format!("bot{id}_bot")),
        }
    }

    #[tokio::test]
    async fn a_token_is_sealed_per_grant_and_bot_and_opens_only_with_its_key() {
        let (vault, dir) = vault().await;
        let issued = vault.create_grant("c", 1, b"session").await.unwrap();
        let grant = vault.open(issued.access.expose()).await.unwrap();
        let key = grant.session_key();
        let token = BotToken::parse(TOKEN).unwrap();

        let stored = vault
            .store_bot_token(&grant.grant_id, &key, &bot(31), &token, None)
            .await
            .unwrap();
        assert_eq!(stored, Stored::Connected);
        let (row, opened) = vault
            .open_bot_token(&grant.grant_id, &key, 31)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(opened.expose(), TOKEN);
        assert_eq!(row.username.as_deref(), Some("bot31_bot"));
        assert_eq!(row.app_id, "app31");

        // Another Grant's key opens nothing; nor does a row moved to another bot.
        let other = vault.create_grant("c", 1, b"session").await.unwrap();
        let other_key = vault
            .open(other.access.expose())
            .await
            .unwrap()
            .session_key();
        assert!(matches!(
            vault.open_bot_token(&grant.grant_id, &other_key, 31).await,
            Err(VaultError::Corrupt { .. })
        ));
        sqlx::query("UPDATE bot_tokens SET bot_id = 32")
            .execute(&vault.pool)
            .await
            .unwrap();
        assert!(
            vault
                .open_bot_token(&grant.grant_id, &key, 32)
                .await
                .is_err()
        );

        // The database file holds no token, nor its secret part.
        vault.close().await;
        let mut dump = std::fs::read(dir.path().join("v.db")).unwrap();
        dump.extend(std::fs::read(dir.path().join("v.db-wal")).unwrap_or_default());
        let secret = TOKEN.split_once(':').unwrap().1.as_bytes();
        assert!(!dump.windows(secret.len()).any(|w| w == secret));
    }

    #[tokio::test]
    async fn a_replace_refuses_another_bot_and_keeps_the_old_token() {
        let (vault, _dir) = vault().await;
        let issued = vault.create_grant("c", 1, b"session").await.unwrap();
        let grant = vault.open(issued.access.expose()).await.unwrap();
        let key = grant.session_key();
        let first = BotToken::parse(TOKEN).unwrap();
        vault
            .store_bot_token(&grant.grant_id, &key, &bot(31), &first, None)
            .await
            .unwrap();

        let foreign = BotToken::parse("app99:another-bots-secret").unwrap();
        let refused = vault
            .store_bot_token(&grant.grant_id, &key, &bot(99), &foreign, Some(31))
            .await;
        assert!(matches!(
            refused,
            Err(BotStoreError::WrongBot {
                expected: 31,
                found: 99
            })
        ));
        let (_, kept) = vault
            .open_bot_token(&grant.grant_id, &key, 31)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(kept.expose(), TOKEN);
        assert_eq!(vault.list_bots(&grant.grant_id).await.unwrap().len(), 1);

        let renewed = BotToken::parse("app31:a-new-secret").unwrap();
        let replaced = vault
            .store_bot_token(&grant.grant_id, &key, &bot(31), &renewed, Some(31))
            .await
            .unwrap();
        assert_eq!(replaced, Stored::Replaced);
        let (row, now) = vault
            .open_bot_token(&grant.grant_id, &key, 31)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(now.expose(), "app31:a-new-secret");
        assert!(row.replaced_at.is_some());
    }

    #[tokio::test]
    async fn at_most_ten_bots_and_forget_deletes_one() {
        let (vault, _dir) = vault().await;
        let issued = vault.create_grant("c", 1, b"session").await.unwrap();
        let grant = vault.open(issued.access.expose()).await.unwrap();
        let key = grant.session_key();
        let token = BotToken::parse(TOKEN).unwrap();
        for id in 1..=MAX_BOTS_PER_GRANT as i64 {
            vault
                .store_bot_token(&grant.grant_id, &key, &bot(id), &token, None)
                .await
                .unwrap();
        }
        assert!(matches!(
            vault
                .store_bot_token(&grant.grant_id, &key, &bot(11), &token, None)
                .await,
            Err(BotStoreError::TooManyBots)
        ));
        // A bot it has already is still replaced.
        assert_eq!(
            vault
                .store_bot_token(&grant.grant_id, &key, &bot(3), &token, None)
                .await
                .unwrap(),
            Stored::Replaced
        );
        assert!(vault.forget_bot(&grant.grant_id, 3).await.unwrap());
        assert!(!vault.forget_bot(&grant.grant_id, 3).await.unwrap());
        assert_eq!(vault.list_bots(&grant.grant_id).await.unwrap().len(), 9);
    }

    #[tokio::test]
    async fn revoke_forget_and_the_expiry_purge_erase_the_tokens() {
        let (vault, _dir) = vault().await;
        let token = BotToken::parse(TOKEN).unwrap();
        let rows = |vault: &Vault| {
            let pool = vault.pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM bot_tokens")
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };

        // Revoke and /forget delete the Grant.
        let issued = vault.create_grant("c", 1, b"session").await.unwrap();
        let grant = vault.open(issued.access.expose()).await.unwrap();
        vault
            .store_bot_token(&grant.grant_id, &grant.session_key(), &bot(1), &token, None)
            .await
            .unwrap();
        assert_eq!(rows(&vault).await, 1);
        vault.delete_grant(&grant.grant_id).await.unwrap();
        assert_eq!(rows(&vault).await, 0);
        assert!(matches!(
            vault
                .store_bot_token(&grant.grant_id, &grant.session_key(), &bot(1), &token, None)
                .await,
            Err(BotStoreError::GrantGone)
        ));

        // The purge deletes a Grant whose Tokens all expired.
        let clock = crate::sessions::PausedClock::new();
        let (vault, _dir) = {
            let (v, d) = vault_with(&clock).await;
            (v, d)
        };
        let issued = vault.create_grant("c", 1, b"session").await.unwrap();
        let grant = vault.open(issued.access.expose()).await.unwrap();
        vault
            .store_bot_token(&grant.grant_id, &grant.session_key(), &bot(1), &token, None)
            .await
            .unwrap();
        clock.advance(TokenTtl::default().refresh + std::time::Duration::from_secs(1));
        vault.purge_expired().await.unwrap();
        assert_eq!(rows(&vault).await, 0);
    }

    async fn vault_with(clock: &crate::sessions::PausedClock) -> (Vault, tempfile::TempDir) {
        let (vault, dir) = vault().await;
        (vault.with_clock(clock.clone()), dir)
    }
}
