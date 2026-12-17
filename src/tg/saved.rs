//! Saved Messages as Topics (#163), independent of grammers/TL: Telegram
//! splits the Account's Saved Messages by where each message came from (a
//! saved dialog per source Chat, `messages.getSavedDialogs`), and reads one
//! of them with `messages.getSavedHistory` (get_messages `saved_from`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    TgError,
    chats::{ChatId, ChatRef, RawPeer, rfc3339},
    messages::{Issuer, KnownHashes},
    topics::MAX_LISTED_TOPICS,
};

/// The most saved dialogs get_chat_info lists: as many as a forum's Topics.
pub const MAX_SAVED_DIALOGS: usize = MAX_LISTED_TOPICS;

/// Where some of the Account's Saved Messages came from, as get_chat_info
/// lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SavedDialog {
    /// The source Chat: pass it as get_messages `saved_from` (with the Saved
    /// Messages `chat_id`), or to the other tools.
    pub chat_id: String,
    pub title: String,
    /// The account's own notes, not saved from anywhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_self: bool,
    /// The newest message saved from it, UTC, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_date: Option<String>,
}

/// A saved dialog as Telegram describes it (`savedDialog`): its source
/// Chat, and the date of its top message when the answer carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawSavedDialog {
    pub peer: ChatId,
    pub date: Option<i32>,
}

/// What one `messages.getSavedDialogs` answered.
#[derive(Debug, Clone, Default)]
pub struct SavedDialogsAnswer {
    /// In Telegram's order: most recent first.
    pub dialogs: Vec<RawSavedDialog>,
    /// Telegram's total (`savedDialogsSlice.count`), at least `dialogs`.
    pub count: usize,
    pub peers: Vec<RawPeer>,
}

/// get_chat_info's `saved_dialogs` and `saved_dialogs_truncated`: the first
/// [`MAX_SAVED_DIALOGS`] in Telegram's order, named by the answer's peers,
/// and whether there are more.
pub fn listed(answer: &SavedDialogsAnswer, known: KnownHashes<'_>) -> (Vec<SavedDialog>, bool) {
    let issuer = Issuer::new(&answer.peers, known);
    let truncated = answer.count.max(answer.dialogs.len()) > MAX_SAVED_DIALOGS;
    let dialogs = answer
        .dialogs
        .iter()
        .take(MAX_SAVED_DIALOGS)
        .map(|d| {
            let peer = issuer.peer(d.peer);
            SavedDialog {
                chat_id: issuer.issue(d.peer, ChatRef::from(d.peer)).to_string(),
                title: peer.map_or_else(|| "Unknown chat".into(), |p| p.title.clone()),
                is_self: peer.is_some_and(|p| p.is_self),
                last_message_date: d.date.map(rfc3339),
            }
        })
        .collect();
    (dialogs, truncated)
}

/// What `saved_from` on a Chat that isn't the Account's Saved Messages says.
pub fn not_saved_messages(chat: ChatId) -> TgError {
    TgError::InvalidInput(format!(
        "saved_from only reads Saved Messages (the chat with is_self: true): {chat} is another \
         chat. Leave out saved_from"
    ))
}
