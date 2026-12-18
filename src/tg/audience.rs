//! One message's audience (get_messages `audience_of`, #164), independent of
//! grammers/TL: who read the Account's own message and when
//! (`messages.getOutboxReadDate` in a private chat,
//! `messages.getMessageReadParticipants` in a small group), and who reacted
//! with what (`messages.getMessageReactionsList`, paged). None of these
//! marks anything read. When Telegram doesn't tell, the answer says why
//! ([`Unknown`]) rather than answering with an empty list.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    TgError,
    chats::{ChatId, ChatRef, RawPeer, rfc3339},
    messages::{Issuer, KnownHashes, Reaction},
};

/// Most reactors one page lists, and the default.
pub const MAX_REACTORS: usize = 100;
pub const DEFAULT_REACTORS: usize = 30;
/// Longest `audience_cursor` (Telegram's own offset) this server passes on.
pub const MAX_AUDIENCE_CURSOR_LEN: usize = 256;
/// A small group's readers: Telegram lists them only in groups of at most
/// 100 members.
pub const MAX_READERS: usize = 100;

/// Why Telegram doesn't say who read, or who reacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Unknown {
    /// Only the account's own messages have read receipts.
    NotOwnMessage,
    /// The other side hides when they read (their privacy settings).
    HiddenByThem,
    /// The account hides its own read times, so Telegram hides others' too.
    HiddenByYou,
    /// The other side hasn't read it yet.
    NotReadYet,
    /// Telegram keeps read receipts only for a while (about a week).
    TooOld,
    /// The group is too big for Telegram to list who read.
    GroupTooBig,
    /// A broadcast channel: Telegram doesn't show who reacted or read.
    Channel,
    /// Telegram refused for another reason.
    NotAvailable,
}

impl Unknown {
    /// What Telegram's refusal `code` of a read receipt or reactions call
    /// means; `None`: not one of these, an ordinary error.
    pub fn of(code: &str) -> Option<Unknown> {
        Some(match code {
            "USER_PRIVACY_RESTRICTED" => Unknown::HiddenByThem,
            "YOUR_PRIVACY_RESTRICTED" => Unknown::HiddenByYou,
            "MESSAGE_NOT_READ_YET" => Unknown::NotReadYet,
            "MESSAGE_TOO_OLD" | "MSG_TOO_OLD" => Unknown::TooOld,
            "CHAT_TOO_BIG" => Unknown::GroupTooBig,
            "BROADCAST_FORBIDDEN" => Unknown::Channel,
            "PEER_ID_INVALID"
            | "CHAT_ADMIN_REQUIRED"
            | "CHANNEL_PRIVATE"
            | "MSG_ID_INVALID"
            | "MESSAGE_ID_INVALID" => Unknown::NotAvailable,
            _ => return None,
        })
    }
}

/// Someone who read the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reader {
    /// A `user:N~H` id, usable with the other tools.
    pub id: String,
    /// Absent when Telegram didn't describe them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When they read it, UTC, RFC 3339.
    pub date: String,
}

/// Someone who reacted, and with what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reactor {
    /// A `user:N~H` id (or `channel:N~H` for a channel reacting as itself).
    pub id: String,
    pub name: String,
    /// A standard emoji, or `custom` / `paid` as get_messages counts them.
    #[schemars(length(max = 16))]
    pub emoji: String,
    /// When they reacted, UTC, RFC 3339.
    pub date: String,
}

/// One message's audience.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Audience {
    pub message_id: i32,
    /// A private chat: when the other side read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<String>,
    /// A group: who read it and when, at most 100 (an empty list: nobody yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = MAX_READERS))]
    pub read_by: Option<Vec<Reader>>,
    /// Telegram doesn't tell who read it, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_unknown: Option<Unknown>,
    /// Who reacted with what, newest first, at most `limit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = MAX_REACTORS))]
    pub reactions: Option<Vec<Reactor>>,
    /// How many reactions it has in all, as Telegram counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions_total: Option<u32>,
    /// Pass back as `audience_cursor`, with the same `audience_of`, for more
    /// reactors; absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = MAX_AUDIENCE_CURSOR_LEN))]
    pub reactions_cursor: Option<String>,
    /// Telegram doesn't tell who reacted, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions_unknown: Option<Unknown>,
}

/// What Telegram said of who read the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawRead {
    /// `messages.getOutboxReadDate`: when (Unix seconds).
    At(i32),
    /// `messages.getMessageReadParticipants`: user ids and when.
    Readers(Vec<(i64, i32)>),
    Unknown(Unknown),
}

/// One page of `messages.getMessageReactionsList`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawReactions {
    /// Who, with what, when (Unix seconds), newest first.
    pub reactors: Vec<(ChatId, Reaction, i32)>,
    pub count: i32,
    pub next_offset: Option<String>,
}

/// Which page of reactors to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionsPage {
    pub limit: usize,
    /// A `reactions_cursor` of the same message.
    pub cursor: Option<String>,
}

/// The audience from what Telegram answered; ids issued with the answers'
/// `peers` and `known` hashes, names from `peers`.
pub fn assemble(
    message_id: i32,
    read: RawRead,
    reactions: Result<RawReactions, Unknown>,
    peers: &[RawPeer],
    known: KnownHashes<'_>,
) -> Audience {
    let issuer = Issuer::new(peers, known);
    let issue = |id: ChatId| issuer.issue(id, ChatRef::from(id)).to_string();
    let name = |id: ChatId| issuer.peer(id).map(|p| p.title.clone());
    let mut audience = Audience {
        message_id,
        ..Audience::default()
    };
    match read {
        RawRead::At(date) => audience.read_at = Some(rfc3339(date)),
        RawRead::Readers(readers) => {
            audience.read_by = Some(
                readers
                    .into_iter()
                    .take(MAX_READERS)
                    .map(|(user, date)| Reader {
                        id: issue(ChatId::User(user)),
                        name: name(ChatId::User(user)),
                        date: rfc3339(date),
                    })
                    .collect(),
            )
        }
        RawRead::Unknown(why) => audience.read_unknown = Some(why),
    }
    match reactions {
        Ok(page) => {
            audience.reactions_total = u32::try_from(page.count).ok();
            audience.reactions_cursor = page
                .next_offset
                .filter(|o| !o.is_empty() && o.len() <= MAX_AUDIENCE_CURSOR_LEN);
            audience.reactions = Some(
                page.reactors
                    .into_iter()
                    .take(MAX_REACTORS)
                    .map(|(who, reaction, date)| Reactor {
                        id: issue(who),
                        name: name(who).unwrap_or_else(|| who.to_string()),
                        emoji: match reaction {
                            Reaction::Emoji(e) => e,
                            Reaction::Custom => "custom".into(),
                            Reaction::Paid => "paid".into(),
                        },
                        date: rfc3339(date),
                    })
                    .collect(),
            );
        }
        Err(why) => audience.reactions_unknown = Some(why),
    }
    audience
}

/// What an `audience_cursor` from another message, or not ours, says.
pub fn bad_cursor() -> TgError {
    TgError::InvalidInput(
        "audience_cursor is not one this server returned for this message: leave it out for the \
         first page"
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telegrams_refusals_say_why_and_anything_else_is_an_error() {
        for (code, why) in [
            ("USER_PRIVACY_RESTRICTED", Unknown::HiddenByThem),
            ("YOUR_PRIVACY_RESTRICTED", Unknown::HiddenByYou),
            ("MESSAGE_NOT_READ_YET", Unknown::NotReadYet),
            ("MESSAGE_TOO_OLD", Unknown::TooOld),
            ("MSG_TOO_OLD", Unknown::TooOld),
            ("CHAT_TOO_BIG", Unknown::GroupTooBig),
            ("BROADCAST_FORBIDDEN", Unknown::Channel),
            ("MESSAGE_ID_INVALID", Unknown::NotAvailable),
        ] {
            assert_eq!(Unknown::of(code), Some(why), "{code}");
        }
        assert_eq!(Unknown::of("FLOOD_WAIT_30"), None);
        assert_eq!(Unknown::of("AUTH_KEY_UNREGISTERED"), None);
    }
}
