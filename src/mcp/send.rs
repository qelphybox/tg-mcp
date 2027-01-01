//! The sending tools of the `write` Scope (ADR-0010), in their own router, so
//! their Scope is the block they are in:
//!
//! - `send_message` (#46) checks and formats its input as `save_draft` does,
//!   and sends it at once (ADR-0008) to any Chat it can name, never the same
//!   text to the same Chat twice within a minute of a send
//!   ([`crate::recent_sends`]);
//! - `react` and `mark_read` (#47), which also clears unread mentions and
//!   reactions (#209);
//! - `edit_message` and `pin_message` (#209): a change to a message already
//!   there, never a new one;
//! - `delete_messages` (#210): only what `send_message` or `send_poll` sent
//!   in the last 48 hours;
//! - `send_poll` and `vote` (#211): a poll is a send like a message; a vote
//!   is not, and never answers a quiz.
//!
//! No rule of ours says which Chats: Telegram's own refusals (privacy
//! settings, membership, slow mode, `PEER_FLOOD`) are reported as they come.
//!
//! Whether a human approves each call is the MCP client's business: the
//! annotations ask clients to, and nothing here relies on it. Each spends the
//! Account's Writes budget; only a sent message counts against the Chat's
//! Send cap. Logs carry ids only, never a message's text.

use rmcp::{
    ErrorData,
    handler::server::{
        tool::Extension,
        wrapper::{Json, Parameters},
    },
    schemars, tool, tool_router,
};
use serde::{Deserialize, Deserializer, Serialize};

use super::{TgMcp, caller, telegram, tool_error};
use crate::{
    auth::Caller,
    recent_sends::{Duplicate, SendKey},
    tg::{
        Telegram, TgError,
        chats::{CHAT_REF_MAX_LEN, CHAT_REF_PATTERN, ChatRef, rfc3339},
        compose::{self, MAX_INPUT_CHARS},
        delete::{self, DeleteMessages, MAX_DELETE},
        edit::{EditMessage, PinMessage},
        mark_read::MarkRead,
        markdown::TextFormat,
        messages::MAX_POLL_OPTIONS,
        polls::{MAX_OPTION_CHARS, MAX_OPTIONS, MAX_QUESTION_CHARS, NewPoll, Vote},
        reactions::{self, MAX_EMOJI_CHARS, NewReaction},
        send::NewMessage,
    },
};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendMessageParams {
    /// A chat id exactly as list_chats or find_chats gave it, e.g.
    /// `user:N~H`, `channel:N~H` or `chat:N`.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// The message, 1 to 4096 characters once formatted.
    #[schemars(length(min = 1, max = MAX_INPUT_CHARS))]
    pub text: String,
    /// The id of a message in the same chat to reply to.
    #[schemars(range(min = 1))]
    pub reply_to: Option<i32>,
    /// Forums only: the Topic to send in (an id from get_chat_info `topics`;
    /// General is 1). Needed unless `reply_to` is given.
    #[schemars(range(min = 1))]
    pub topic: Option<i32>,
    /// `markdown` (default) or `plain`.
    pub format: Option<TextFormat>,
}

/// What became of a message send_message sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SendStatus {
    /// Telegram took it: it is in the chat.
    Sent,
}

/// send_message's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct SendResult {
    pub status: SendStatus,
    /// The chat, as given.
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    /// The new message's id in the chat.
    pub message_id: i32,
    /// When Telegram dated it (UTC).
    #[schemars(length(max = 40))]
    pub date: String,
    /// In a forum: the Topic it went to (General is 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReactParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// The message to react to, an id from get_messages.
    #[schemars(range(min = 1))]
    pub message_id: i32,
    /// One standard reaction emoji, e.g. "👍"; null removes the account's
    /// reaction. Required: pass null explicitly to remove.
    #[serde(deserialize_with = "nullable")]
    #[schemars(required, schema_with = "emoji_or_null")]
    pub emoji: Option<String>,
}

/// A field that must be given, as a value or `null`.
fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

/// `emoji`: a short string, or `null`.
fn emoji_or_null(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "minLength": 1,
        "maxLength": MAX_EMOJI_CHARS,
    })
}

/// What react did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReactStatus {
    /// The account's reaction on the message is `emoji`, replacing any
    /// other it had there.
    Set,
    /// The account has no reaction on the message.
    Removed,
}

/// react's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct ReactResult {
    pub status: ReactStatus,
    /// The chat, as given.
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    pub message_id: i32,
    /// `set`: the reaction, as Telegram names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = MAX_EMOJI_CHARS))]
    pub emoji: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MarkReadParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// Mark read up to and including this message (an id from
    /// get_messages). Omit for the latest message.
    #[schemars(range(min = 1))]
    pub up_to: Option<i32>,
    /// Forums only: mark only this Topic read (an id from get_chat_info
    /// `topics`; General is 1). Omit for the whole chat.
    #[schemars(range(min = 1))]
    pub topic: Option<i32>,
    /// Also clear the chat's (or the Topic's) unread mentions of the user.
    pub mentions: Option<bool>,
    /// Also clear the unread reactions to the user's messages there.
    pub reactions: Option<bool>,
}

/// mark_read's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct MarkReadResult {
    /// The chat, as given.
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    /// In a forum: the Topic marked read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<i32>,
    /// The last message marked read; absent: everything up to the latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to: Option<i32>,
    /// true: the unread mentions there were cleared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mentions: bool,
    /// true: the unread reactions there were cleared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reactions: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EditMessageParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// The user's own message to edit, an id from get_messages.
    #[schemars(range(min = 1))]
    pub message_id: i32,
    /// The new text, 1 to 4096 characters once formatted.
    #[schemars(length(min = 1, max = MAX_INPUT_CHARS))]
    pub text: String,
    /// `markdown` (default) or `plain`.
    pub format: Option<TextFormat>,
}

/// What edit_message did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditStatus {
    /// The message reads the new text now, marked edited.
    Edited,
    /// It already read so: nothing changed.
    Unchanged,
}

/// edit_message's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct EditResult {
    pub status: EditStatus,
    /// The chat, as given.
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    pub message_id: i32,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PinMessageParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// The message to pin or unpin, an id from get_messages.
    #[schemars(range(min = 1))]
    pub message_id: i32,
    /// true: unpin it instead. Default false.
    pub unpin: Option<bool>,
    /// true: notify the chat's members of the pin. Default false: silent.
    pub notify: Option<bool>,
}

/// What pin_message did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PinStatus {
    /// The message is pinned.
    Pinned,
    /// The message is not pinned.
    Unpinned,
}

/// pin_message's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct PinResult {
    pub status: PinStatus,
    /// The chat, as given.
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    pub message_id: i32,
    /// `pinned`: whether the chat's members were notified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteMessagesParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// 1 to 10 ids of messages send_message or send_poll sent there in the
    /// last 48 hours.
    #[schemars(length(min = 1, max = MAX_DELETE))]
    pub message_ids: Vec<i32>,
}

/// delete_messages' answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct DeleteResult {
    /// The chat, as given.
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    /// The ids deleted for everyone, as asked.
    #[schemars(length(max = MAX_DELETE))]
    pub message_ids: Vec<i32>,
    /// How many Telegram says it deleted: fewer when some were already gone.
    pub deleted: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendPollParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// What the poll asks, 1 to 255 characters, plain text.
    #[schemars(length(min = 1, max = MAX_QUESTION_CHARS))]
    pub question: String,
    /// 2 to 10 answers, each 1 to 100 characters and different, in order.
    #[schemars(length(min = 2, max = MAX_OPTIONS), inner(length(min = 1, max = MAX_OPTION_CHARS)))]
    pub options: Vec<String>,
    /// More than one answer may be chosen. Default false.
    pub multiple: Option<bool>,
    /// Nobody sees who voted for what. Default true; channels take only
    /// anonymous polls.
    pub anonymous: Option<bool>,
    /// Forums only: the Topic to send in (General is 1).
    #[schemars(range(min = 1))]
    pub topic: Option<i32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct VoteParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// The poll's message, an id from get_messages.
    #[schemars(range(min = 1))]
    pub message_id: i32,
    /// The answers to vote for, as indexes into the poll's `options` in
    /// get_messages (0 is the first); several only in a multiple-choice
    /// poll. Empty retracts the account's vote.
    #[schemars(length(max = MAX_POLL_OPTIONS), inner(range(max = 11)))]
    pub options: Vec<usize>,
}

/// What a vote did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoteStatus {
    Voted,
    /// The account's vote was taken back.
    Retracted,
}

/// vote's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct VoteResult {
    pub status: VoteStatus,
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    pub message_id: i32,
    /// The answers voted for, as indexes; empty when retracted.
    #[schemars(length(max = MAX_POLL_OPTIONS))]
    pub options: Vec<usize>,
}

/// The sending tools of the `write` Scope.
#[tool_router(router = send_tools, vis = "pub(super)")]
impl TgMcp {
    #[tool(
        title = "Send message",
        description = "Send a message as the user: `text` into one chat (`chat_id` as list_chats \
or find_chats gave it, passed verbatim), where everyone in it reads it as written by the user. \
It is sent at once; delete_messages can delete it for everyone within 48 hours, and edit_message \
changes its text. Telegram may refuse a chat (the \
person's privacy settings, not a member, slow mode): an error says why. A recipient who charges \
Stars per message, or takes messages only from Premium users, is refused: this server never pays, \
nothing is sent; offer save_draft instead. `format` is `markdown` (default): \
**bold**, *italic* or _italic_, `inline code`, ``` code blocks (```lang on the first line names \
the language), [text](https://…) links (http, https, tg and mailto); a backslash before a \
punctuation character writes it as is; anything else, and a marker without its partner, stays \
as typed. `format: \"plain\"` sends the text exactly as given. 1 to 4096 characters once \
formatted: longer is an error, never split. `reply_to`: the id of a message in the same chat to \
reply to (no partial quotes). In a forum (get_chat_info lists its `topics`) give `topic` \
(General is 1), or `reply_to` a message, whose Topic it then goes to; neither is an error, and \
so is `topic` on a chat that is no forum. Text only: no media, no forwarding. Returns `status: \
\"sent\"` with the `message_id`, its `date`, the `chat_id`, and the `topic` and `reply_to` it \
went to. The same text to the same chat within 60 s of sending it is not sent again: an error \
says \"already sent: message N\". Each message counts against the account's writes budget and \
the chat's limit of 5 messages a minute. An error that says to retry in N s, or PEER_FLOOD, \
means nothing was sent: never retry it on your own; tell the user.",
        annotations(
            title = "Send message",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn send_message(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<SendMessageParams>,
    ) -> Result<Json<SendResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        for (name, id) in [("reply_to", params.reply_to), ("topic", params.topic)] {
            if id.is_some_and(|id| id < 1) {
                return Err(invalid(format!("{name} must be a positive id")));
            }
        }
        let text = compose::prepare_message(&params.text, params.format.unwrap_or_default())
            .map_err(tool_error)?;
        let caller = caller(&parts)?;
        let message = NewMessage::new(chat, text, params.reply_to, params.topic);
        let key = self
            .recent_sends
            .key(caller.account_id, chat.chat(), &message.text);
        // Claimed before it goes to Telegram, so two identical calls at once
        // send one; a send Telegram refuses releases the claim.
        let claim = self
            .recent_sends
            .claim(key)
            .map_err(|duplicate| refuse_duplicate(caller, &key, duplicate))?;
        let sent = caller
            .telegram
            .send_message(message)
            .await
            .map_err(tool_error)?;
        claim.sent(sent.id);
        // For delete_messages (#210). The message is sent whatever happens here.
        if let Some(log) = &self.sent_log
            && let Err(err) = log.record_sent(caller.account_id, sent.chat, sent.id).await
        {
            tracing::warn!(error = %err, chat = %sent.chat, message_id = sent.id, "recording a sent message failed");
        }
        // Ids only: never the text.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %sent.chat,
            message_id = sent.id,
            "message sent"
        );
        Ok(Json(SendResult {
            status: SendStatus::Sent,
            chat_id: chat.to_string(),
            message_id: sent.id,
            date: rfc3339(sent.date),
            topic: sent.topic,
            reply_to: sent.reply_to,
        }))
    }

    #[tool(
        title = "React to a message",
        description = "React to a message as the user: set the account's reaction on message \
`message_id` (as get_messages gave it) of one chat (`chat_id` as list_chats or find_chats gave \
it, passed verbatim) to `emoji`, one standard Telegram reaction such as 👍 ❤ 🔥 🎉 😁 🤔 👌 🙏, \
replacing the account's previous reaction on that message; `emoji: null` removes it. Everyone \
in the chat sees it as the user's. Custom emoji and paid (Telegram Stars) reactions are not \
supported, and an emoji that is no standard reaction is an error that lists them; a chat whose \
admins allow only some reactions, or none, refuses the others with an error. Setting the reaction that \
is already there changes nothing and is no error. Counts against the account's writes budget \
(not the chat's limit of messages). get_messages shows a message's reactions as counts. \
Returns `status` (`set` or `removed`), the `chat_id`, `message_id` and the `emoji` as Telegram \
names it. An error that says to retry in N s, or \
PEER_FLOOD, means nothing was written: never retry it on your own; tell the user.",
        annotations(
            title = "React to a message",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn react(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<ReactParams>,
    ) -> Result<Json<ReactResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        if params.message_id < 1 {
            return Err(invalid("message_id must be a positive id".into()));
        }
        let emoji = params
            .emoji
            .as_deref()
            .map(reactions::requested)
            .transpose()
            .map_err(tool_error)?;
        let caller = caller(&parts)?;
        let reacted = telegram(&parts)?
            .react(NewReaction {
                chat,
                message_id: params.message_id,
                emoji,
            })
            .await
            .map_err(tool_error)?;
        // Ids only: neither the message nor the emoji is logged.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %reacted.chat,
            message_id = reacted.message_id,
            set = reacted.emoji.is_some(),
            "reaction written"
        );
        Ok(Json(ReactResult {
            status: if reacted.emoji.is_some() {
                ReactStatus::Set
            } else {
                ReactStatus::Removed
            },
            chat_id: chat.to_string(),
            message_id: reacted.message_id,
            emoji: reacted.emoji,
        }))
    }

    #[tool(
        title = "Mark as read",
        description = "Mark a chat as read as the user (`chat_id` as list_chats or find_chats \
gave it, passed verbatim): up to its latest message, or up to and including message `up_to` (as \
get_messages gave it). The unread counter clears on all the account's devices, and in a \
private chat the other person sees their messages as read. In a forum (get_chat_info lists its \
`topics`) `topic` marks only that Topic read (General is 1), up to its latest message or \
`up_to`; without `topic` the whole chat. `topic` on a chat that is no forum, or a Topic it \
doesn't have, is an error. `mentions: true` also clears the chat's (or the Topic's) unread \
mentions of the user, and `reactions: true` the unread reactions to the user's messages there \
(list_chats `unread_mentions` / `unread_reactions` drop to 0; get_messages `unread` reads them \
first). Marking read again changes nothing. Counts against the account's writes budget, at \
least once more for each of `mentions` and `reactions`. Returns the `chat_id`, the `topic` and \
`up_to` it marked read (no `up_to`: up to the latest message), and `mentions` / `reactions: \
true` when it cleared them. An error that says to retry in N s means nothing more was marked \
(with `mentions` or `reactions` the chat itself may already be read): never retry it on your \
own; tell the user.",
        annotations(
            title = "Mark as read",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn mark_read(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<MarkReadParams>,
    ) -> Result<Json<MarkReadResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        for (name, id) in [("up_to", params.up_to), ("topic", params.topic)] {
            if id.is_some_and(|id| id < 1) {
                return Err(invalid(format!("{name} must be a positive id")));
            }
        }
        let caller = caller(&parts)?;
        let marked = telegram(&parts)?
            .mark_read(MarkRead {
                chat,
                up_to: params.up_to,
                topic: params.topic,
                mentions: params.mentions.unwrap_or(false),
                reactions: params.reactions.unwrap_or(false),
            })
            .await
            .map_err(tool_error)?;
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %marked.chat,
            topic = marked.topic,
            up_to = marked.up_to,
            mentions = marked.mentions,
            reactions = marked.reactions,
            "chat marked read"
        );
        Ok(Json(MarkReadResult {
            chat_id: chat.to_string(),
            topic: marked.topic,
            up_to: marked.up_to,
            mentions: marked.mentions,
            reactions: marked.reactions,
        }))
    }

    #[tool(
        title = "Edit message",
        description = "Edit the text of one of the user's own messages: message `message_id` (as \
get_messages gave it, `outgoing: true`) of one chat (`chat_id` as list_chats or find_chats gave \
it, passed verbatim) reads `text` from now on, and everyone in the chat sees it marked edited. \
Text messages only: a message with media keeps its caption and media, and is an error. Same \
`format` and limit as send_message: `markdown` (default) or `plain`, 1 to 4096 characters once \
formatted, never split. Telegram decides what may be edited: another person's message, a \
message older than Telegram's edit window (about two days) or a chat the user can't edit in \
is an error that says what happened, and nothing is changed. The same text again changes \
nothing and is no error (`status: \"unchanged\"`). Not a new message: counts against the \
account's writes budget, not the chat's limit of messages. Returns `status` (`edited` or \
`unchanged`), the `chat_id` and `message_id`. An error that says to retry in N s means nothing \
was changed: never retry it on your own; tell the user.",
        annotations(
            title = "Edit message",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn edit_message(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<EditMessageParams>,
    ) -> Result<Json<EditResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        if params.message_id < 1 {
            return Err(invalid("message_id must be a positive id".into()));
        }
        let text = compose::prepare_message(&params.text, params.format.unwrap_or_default())
            .map_err(tool_error)?;
        let caller = caller(&parts)?;
        let edited = telegram(&parts)?
            .edit_message(EditMessage {
                chat,
                message_id: params.message_id,
                text,
            })
            .await
            .map_err(tool_error)?;
        // Ids only: never the text.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %edited.chat,
            message_id = edited.message_id,
            changed = edited.changed,
            "message edited"
        );
        Ok(Json(EditResult {
            status: if edited.changed {
                EditStatus::Edited
            } else {
                EditStatus::Unchanged
            },
            chat_id: chat.to_string(),
            message_id: edited.message_id,
        }))
    }

    #[tool(
        title = "Pin message",
        description = "Pin a message as the user: message `message_id` (as get_messages gave \
it) of one chat (`chat_id` as list_chats or find_chats gave it, passed verbatim) becomes one of \
the chat's pinned messages; `unpin: true` unpins it instead. Silent by default: `notify: true` \
notifies the chat's members, only when the user asked for it. In a private chat it is pinned \
for both sides. In groups and channels Telegram decides who may pin: without that right, or \
for a message the chat doesn't have, an error says what happened, and nothing is changed. \
Pinning what is pinned, or unpinning what isn't, changes nothing and is no error. Counts \
against the account's writes budget, not the chat's limit of messages. get_messages \
`pinned_only: true` lists the pinned messages. Returns `status` (`pinned` or `unpinned`), the \
`chat_id`, `message_id` and, when pinned, whether it `notified`. An error that says to retry in \
N s means nothing was changed: never retry it on your own; tell the user.",
        annotations(
            title = "Pin message",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn pin_message(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<PinMessageParams>,
    ) -> Result<Json<PinResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        if params.message_id < 1 {
            return Err(invalid("message_id must be a positive id".into()));
        }
        let unpin = params.unpin.unwrap_or(false);
        let notify = params.notify.unwrap_or(false);
        let caller = caller(&parts)?;
        let pinned = telegram(&parts)?
            .pin_message(PinMessage {
                chat,
                message_id: params.message_id,
                unpin,
                notify,
            })
            .await
            .map_err(tool_error)?;
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %pinned.chat,
            message_id = pinned.message_id,
            pinned = pinned.pinned,
            notify,
            "message pin written"
        );
        Ok(Json(PinResult {
            status: if pinned.pinned {
                PinStatus::Pinned
            } else {
                PinStatus::Unpinned
            },
            chat_id: chat.to_string(),
            message_id: pinned.message_id,
            notified: pinned.pinned.then_some(notify),
        }))
    }

    #[tool(
        title = "Delete messages",
        description = "Delete, for everyone, messages the user sent through this server: up to \
10 `message_ids` of one chat (`chat_id` as list_chats or find_chats gave it, passed verbatim), \
each one send_message or send_poll sent in the last 48 hours (its `message_id`). Nothing else can be deleted: \
another person's message, one the user wrote by hand, or one older than 48 hours is an error \
that names it, and then nothing of the call is deleted. Deletion can't be undone: every member \
of the chat stops seeing the messages. Counts against the account's writes budget (not the \
chat's limit of messages). Returns the `chat_id`, the `message_ids` and `deleted`, how many \
Telegram deleted (fewer when some were already gone). An error that says to retry in N s \
means nothing was deleted: never retry it on your own; tell the user.",
        annotations(
            title = "Delete messages",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn delete_messages(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<DeleteMessagesParams>,
    ) -> Result<Json<DeleteResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        let mut ids = params.message_ids;
        if ids.is_empty() || ids.len() > MAX_DELETE {
            return Err(invalid(format!("message_ids takes 1 to {MAX_DELETE} ids")));
        }
        if ids.iter().any(|id| *id < 1) {
            return Err(invalid("message_ids must be positive ids".into()));
        }
        ids.sort_unstable();
        ids.dedup();
        let caller = caller(&parts)?;
        let Some(log) = &self.sent_log else {
            return Err(tool_error(delete::not_sent_here(chat.chat(), &ids)));
        };
        let own = log
            .sent_by_server(caller.account_id, chat.chat(), &ids)
            .await
            .map_err(vault_failed)?;
        let foreign: Vec<i32> = ids.iter().copied().filter(|id| !own.contains(id)).collect();
        if !foreign.is_empty() {
            return Err(tool_error(delete::not_sent_here(chat.chat(), &foreign)));
        }
        let deleted = telegram(&parts)?
            .delete_messages(DeleteMessages {
                chat,
                ids: ids.clone(),
            })
            .await
            .map_err(tool_error)?;
        if let Err(err) = log.forget_sent(caller.account_id, deleted.chat, &ids).await {
            tracing::warn!(error = %err, "forgetting deleted messages failed");
        }
        // Ids and counts only.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %deleted.chat,
            asked = ids.len(),
            deleted = deleted.count,
            "messages deleted"
        );
        Ok(Json(DeleteResult {
            chat_id: chat.to_string(),
            message_ids: ids,
            deleted: deleted.count,
        }))
    }

    #[tool(
        title = "Send poll",
        description = "Send a poll as the user into one chat (`chat_id` as list_chats or \
find_chats gave it, passed verbatim): `question` (1 to 255 characters) and 2 to 10 `options` \
(each 1 to 100 characters, all different), plain text. `multiple: true` lets people choose \
several answers; `anonymous` (default true) hides who voted for what, and channels take only \
anonymous polls. In a forum, `topic` (General is 1). No quizzes. It is sent at once like a \
message: the same poll to the same chat within 60 s is not sent again, and it counts against \
the account's writes budget and the chat's limit of 5 messages a minute; delete_messages can \
delete it within 48 hours. A chat that takes no polls, or refuses the user, is an error saying \
nothing was sent. Returns `status: \"sent\"` with the `message_id`, its `date`, the `chat_id` \
and the `topic`. get_messages shows the poll and its results. An error that says to retry in \
N s, or PEER_FLOOD, means nothing was sent: never retry it on your own; tell the user.",
        annotations(
            title = "Send poll",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn send_poll(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<SendPollParams>,
    ) -> Result<Json<SendResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        if params.topic.is_some_and(|id| id < 1) {
            return Err(invalid("topic must be a positive id".into()));
        }
        let poll = NewPoll::new(
            chat,
            &params.question,
            &params.options,
            params.multiple.unwrap_or(false),
            params.anonymous.unwrap_or(true),
            params.topic,
        )
        .map_err(|e| invalid(e.to_string()))?;
        let caller = caller(&parts)?;
        let key = self
            .recent_sends
            .key(caller.account_id, chat.chat(), &poll.guarded_text());
        let claim = self
            .recent_sends
            .claim(key)
            .map_err(|duplicate| refuse_duplicate(caller, &key, duplicate))?;
        let options = poll.options.len();
        let sent = caller.telegram.send_poll(poll).await.map_err(tool_error)?;
        claim.sent(sent.id);
        if let Some(log) = &self.sent_log
            && let Err(err) = log.record_sent(caller.account_id, sent.chat, sent.id).await
        {
            tracing::warn!(error = %err, chat = %sent.chat, message_id = sent.id, "recording a sent poll failed");
        }
        // Ids and sizes only: never the question or the options.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %sent.chat,
            message_id = sent.id,
            options,
            "poll sent"
        );
        Ok(Json(SendResult {
            status: SendStatus::Sent,
            chat_id: chat.to_string(),
            message_id: sent.id,
            date: rfc3339(sent.date),
            topic: sent.topic,
            reply_to: None,
        }))
    }

    #[tool(
        title = "Vote in a poll",
        description = "Vote as the user in the poll of message `message_id` (as get_messages \
gave it) of one chat (`chat_id` as list_chats or find_chats gave it, passed verbatim): \
`options` are indexes into the poll's `options` as get_messages lists them (0 is the first), \
one, or several in a multiple-choice poll; an empty list retracts the user's vote. A vote \
replaces the user's previous one. In a poll that isn't anonymous everyone in the chat sees \
what the user chose. A quiz is never answered (its answer is final: the user answers it in \
Telegram), and a closed poll takes no votes: both are errors saying nothing was voted, as is a \
message with no poll or an option it doesn't have. Counts against the account's writes budget \
(not the chat's limit of messages). Returns `status` (`voted` or `retracted`), the `chat_id`, \
`message_id` and the `options` voted for; get_messages then shows them `chosen`. An error that \
says to retry in N s means nothing was voted: never retry it on your own; tell the user.",
        annotations(
            title = "Vote in a poll",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn vote(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<VoteParams>,
    ) -> Result<Json<VoteResult>, ErrorData> {
        let invalid = |msg: String| ErrorData::invalid_params(msg, None);
        let chat: ChatRef = params
            .chat_id
            .parse()
            .map_err(|e: TgError| invalid(e.to_string()))?;
        if params.message_id < 1 {
            return Err(invalid("message_id must be a positive id".into()));
        }
        let mut options = params.options;
        if options.len() > MAX_POLL_OPTIONS || options.iter().any(|i| *i >= MAX_POLL_OPTIONS) {
            return Err(invalid(format!(
                "options takes at most {MAX_POLL_OPTIONS} indexes, each below {MAX_POLL_OPTIONS}"
            )));
        }
        options.sort_unstable();
        options.dedup();
        let caller = caller(&parts)?;
        let voted = telegram(&parts)?
            .vote(Vote {
                chat,
                message_id: params.message_id,
                options,
            })
            .await
            .map_err(tool_error)?;
        // Ids and counts only: never which answer.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %voted.chat,
            message_id = voted.message_id,
            options = voted.options.len(),
            "voted"
        );
        Ok(Json(VoteResult {
            status: if voted.options.is_empty() {
                VoteStatus::Retracted
            } else {
                VoteStatus::Voted
            },
            chat_id: chat.to_string(),
            message_id: voted.message_id,
            options: voted.options,
        }))
    }
}

/// What a send of a message already sent says. Ids only in the log.
fn refuse_duplicate(caller: &Caller, key: &SendKey, duplicate: Duplicate) -> ErrorData {
    let message_id = match duplicate {
        Duplicate::Sent { id, .. } => Some(id),
        Duplicate::Sending { .. } => None,
    };
    tracing::info!(
        grant_id = %caller.grant_id,
        chat = %key.chat(),
        message_id,
        "same text to the same chat within a minute: not sent again"
    );
    ErrorData::invalid_params(duplicate.to_string(), None)
}

#[cfg(test)]
mod tests;

fn vault_failed(err: crate::sessions::VaultError) -> ErrorData {
    tracing::error!(error = %err, "delete_messages: vault failed");
    ErrorData::internal_error(
        "the server's database failed; nothing was deleted; try again",
        None,
    )
}
