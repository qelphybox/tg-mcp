//! The messages this server sent (#210): what `delete_messages` may delete.
//!
//! One row per message `send_message` (and later the media send) got from
//! Telegram: the Account, the Chat, the message id and when, never its text.
//! Per Account, like the duplicate guard. A row counts for
//! [`DELETE_WINDOW`]; older ones are ignored when read and purged by
//! [`Vault::purge_expired`] every hour.

use std::time::Duration;

use super::{Vault, VaultError};
use crate::tg::chats::ChatId;

/// How long after it was sent a message may still be deleted.
pub const DELETE_WINDOW: Duration = Duration::from_secs(48 * 60 * 60);

fn window_secs() -> i64 {
    DELETE_WINDOW.as_secs() as i64
}

impl Vault {
    /// Remember that the Account sent `message_id` into `chat` just now.
    /// The same message again keeps its first time.
    pub async fn record_sent(
        &self,
        account_id: i64,
        chat: ChatId,
        message_id: i32,
    ) -> Result<(), VaultError> {
        sqlx::query(
            "INSERT OR IGNORE INTO sent_messages (account_id, chat, message_id, sent_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(account_id)
        .bind(chat.to_string())
        .bind(message_id)
        .bind(self.now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Of `ids`, those the Account sent into `chat` through this server
    /// within [`DELETE_WINDOW`]. Purges the Account's older rows first.
    pub async fn sent_by_server(
        &self,
        account_id: i64,
        chat: ChatId,
        ids: &[i32],
    ) -> Result<Vec<i32>, VaultError> {
        let since = self.now() - window_secs();
        sqlx::query("DELETE FROM sent_messages WHERE account_id = ? AND sent_at < ?")
            .bind(account_id)
            .bind(since)
            .execute(&self.pool)
            .await?;
        let mut found = Vec::new();
        for &id in ids {
            let hit: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM sent_messages
                 WHERE account_id = ? AND chat = ? AND message_id = ? AND sent_at >= ?",
            )
            .bind(account_id)
            .bind(chat.to_string())
            .bind(id)
            .bind(since)
            .fetch_optional(&self.pool)
            .await?;
            if hit.is_some() {
                found.push(id);
            }
        }
        Ok(found)
    }

    /// Forget `ids` of `chat`: they are deleted in Telegram.
    pub async fn forget_sent(
        &self,
        account_id: i64,
        chat: ChatId,
        ids: &[i32],
    ) -> Result<(), VaultError> {
        for &id in ids {
            sqlx::query(
                "DELETE FROM sent_messages WHERE account_id = ? AND chat = ? AND message_id = ?",
            )
            .bind(account_id)
            .bind(chat.to_string())
            .bind(id)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Drop every row older than [`DELETE_WINDOW`]; how many.
    pub(super) async fn purge_sent(&self) -> Result<u64, VaultError> {
        let purged = sqlx::query("DELETE FROM sent_messages WHERE sent_at < ?")
            .bind(self.now() - window_secs())
            .execute(&self.pool)
            .await?;
        Ok(purged.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{PausedClock, TokenTtl};

    #[tokio::test]
    async fn only_what_the_server_sent_in_the_window_counts() {
        let dir = tempfile::tempdir().unwrap();
        let clock = PausedClock::new();
        let vault = Vault::open_path(&dir.path().join("t.db"), TokenTtl::default())
            .await
            .unwrap()
            .with_clock(clock.clone());
        let a = ChatId::User(7);
        vault.record_sent(42, a, 10).await.unwrap();
        vault.record_sent(42, a, 10).await.unwrap();
        // Another Account's: only the hourly purge drops it.
        vault.record_sent(43, ChatId::Channel(9), 11).await.unwrap();

        assert_eq!(
            vault.sent_by_server(42, a, &[10, 11, 12]).await.unwrap(),
            [10]
        );
        assert!(
            vault.sent_by_server(43, a, &[10]).await.unwrap().is_empty(),
            "another account"
        );

        clock.advance(DELETE_WINDOW - Duration::from_secs(1));
        assert_eq!(vault.sent_by_server(42, a, &[10]).await.unwrap(), [10]);
        clock.advance(Duration::from_secs(2));
        assert!(
            vault.sent_by_server(42, a, &[10]).await.unwrap().is_empty(),
            "past 48 hours"
        );

        vault.record_sent(42, a, 20).await.unwrap();
        vault.forget_sent(42, a, &[20]).await.unwrap();
        assert!(vault.sent_by_server(42, a, &[20]).await.unwrap().is_empty());
        assert_eq!(
            vault.purge_sent().await.unwrap(),
            1,
            "the channel's row is past the window"
        );
    }
}
