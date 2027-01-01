//! Deleting messages (#210), independent of grammers/TL: the Account's own
//! messages that this server sent in the last 48 hours, for everyone
//! (`messages.deleteMessages` / `channels.deleteMessages`, `revoke`).
//!
//! Which ids may be deleted is the server's check, against the messages it
//! sent ([`crate::sessions::sent`]); the Telegram layer deletes what it is
//! given. Not a new message, so no Send cap; it spends the Writes budget.

use super::{
    TgError,
    chats::{ChatId, ChatRef},
};

/// At most this many ids in one call.
pub const MAX_DELETE: usize = 10;

/// Delete `ids` of `chat` for everyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteMessages {
    pub chat: ChatRef,
    /// 1 to [`MAX_DELETE`], each once.
    pub ids: Vec<i32>,
}

/// What a deletion did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deleted {
    pub chat: ChatId,
    /// How many messages Telegram says it deleted (`pts_count`); fewer than
    /// asked when some were already gone.
    pub count: usize,
}

/// How a refusal ends: nothing happened.
const UNCHANGED: &str = "nothing was deleted";

/// Some of `ids` aren't messages this server sent in the window.
pub fn not_sent_here(chat: ChatId, ids: &[i32]) -> TgError {
    let ids = ids
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    TgError::InvalidInput(format!(
        "only messages sent through this server in the last 48 hours can be deleted, and \
         {ids} of {chat} are not such messages (another person's, written by hand, or older); \
         {UNCHANGED}"
    ))
}

/// Telegram refused: no right to delete there.
pub fn cant_delete(chat: ChatId, code: &str) -> TgError {
    TgError::InvalidInput(format!(
        "this account can't delete these messages in {chat}: Telegram refused it ({code}); \
         {UNCHANGED}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_say_nothing_was_deleted() {
        for (err, says) in [
            (
                not_sent_here(ChatId::User(7), &[3, 4]),
                "3, 4 of user:7 are not such messages",
            ),
            (
                cant_delete(ChatId::Channel(9), "MESSAGE_DELETE_FORBIDDEN"),
                "MESSAGE_DELETE_FORBIDDEN",
            ),
        ] {
            let TgError::InvalidInput(msg) = err else {
                panic!("not invalid input")
            };
            assert!(
                msg.contains(says) && msg.contains("nothing was deleted"),
                "{msg}"
            );
        }
    }
}
