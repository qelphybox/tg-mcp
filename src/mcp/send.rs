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
//!   is not, and never answers a quiz;
//! - `upload_file` and `send_media` (#212, #191): the user puts a file on a
//!   one-time page ([`crate::uploads`]), and `send_media` sends it like a
//!   message, or with `dry_run` shows what and where without sending.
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
        send_media::{MAX_CAPTION_CHARS, NewMedia, SendKind},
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
    /// 1 to 10 ids of messages send_message, send_poll or send_media sent
    /// there in the last 48 hours.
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

/// upload_file's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct UploadFileResult {
    /// What send_media names the file by.
    #[schemars(length(max = 40))]
    pub upload_id: String,
    /// The page where the user puts the file. A credential: give it to the
    /// user only, never paste it anywhere else.
    #[schemars(length(max = 300))]
    pub url: String,
    /// When the link and the file are gone (UTC).
    #[schemars(length(max = 40))]
    pub expires_at: String,
    /// The largest file the page takes.
    pub max_bytes: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendMediaParams {
    /// A chat id exactly as list_chats or find_chats gave it.
    #[schemars(length(max = CHAT_REF_MAX_LEN), regex(pattern = CHAT_REF_PATTERN))]
    pub chat_id: String,
    /// The file, as upload_file named it, once the user uploaded it.
    #[schemars(length(min = 1, max = 40))]
    pub upload_id: String,
    /// `photo` (JPEG, PNG or WebP, shown as a picture), `document` (any
    /// file, with its name) or `voice` (OGG with Opus audio).
    pub kind: SendKind,
    /// Shown under the file: 0 to 1024 characters once formatted.
    #[schemars(length(max = MAX_INPUT_CHARS))]
    pub caption: Option<String>,
    /// How to read `caption`: `markdown` (default) or `plain`.
    pub format: Option<TextFormat>,
    /// The id of a message in the same chat to reply to.
    #[schemars(range(min = 1))]
    pub reply_to: Option<i32>,
    /// Forums only: the Topic to send in (General is 1).
    #[schemars(range(min = 1))]
    pub topic: Option<i32>,
    /// `true`: send nothing, show what would go where.
    pub dry_run: Option<bool>,
}

/// What send_media did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SendMediaStatus {
    /// Telegram took it: it is in the chat.
    Sent,
    /// `dry_run`: nothing was uploaded or sent.
    Preview,
}

/// The file, as the chat will see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct SentFile {
    /// The file's name as uploaded: the user's, shown with a document.
    #[schemars(length(max = 100))]
    pub name: String,
    #[schemars(length(max = 100))]
    pub mime_type: String,
    pub size_bytes: usize,
    /// A voice message's length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
}

/// One formatted span of the caption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct CaptionSpan {
    /// `bold`, `italic`, `code`, `pre` or `link`.
    #[schemars(length(max = 10))]
    pub format: &'static str,
    /// The characters it covers.
    #[schemars(length(max = 1024))]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 2048))]
    pub url: Option<String>,
}

/// send_media's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct SendMediaResult {
    pub status: SendMediaStatus,
    #[schemars(length(max = CHAT_REF_MAX_LEN))]
    pub chat_id: String,
    /// Preview only: the chat's title or the person's name (content).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 300))]
    pub chat_title: Option<String>,
    /// Sent only: the new message's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i32>,
    /// Sent only: when Telegram dated it (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 40))]
    pub date: Option<String>,
    /// In a forum: the Topic (General is 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i32>,
    /// Preview only: the start of the message it replies to (content).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 110))]
    pub reply_snippet: Option<String>,
    pub kind: SendKind,
    pub file: SentFile,
    /// The caption's text as the chat will read it, formatting markers gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = MAX_CAPTION_CHARS))]
    pub caption: Option<String>,
    /// Preview only: how the caption is formatted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 100))]
    pub caption_formatting: Vec<CaptionSpan>,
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
each one send_message, send_poll or send_media sent in the last 48 hours (its `message_id`). Nothing else can be deleted: \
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

    #[tool(
        title = "Upload a file",
        description = "Get a one-time link where the user puts a file for send_media. Give the \
`url` to the user: they open it in a browser and pick the file (at most 10 MB); an agent with a \
shell can upload one itself with `curl -F file=@path <url>`. The link takes one file and ends \
15 minutes after it was made. The file is kept in the server's memory only, for this \
connection, until send_media sends it or the link ends. The url is a credential: never paste \
it anywhere but to the user. Then call send_media with the `upload_id` (first with `dry_run: \
true` to show the user what would go where). At most 3 links are open at once.",
        annotations(
            title = "Upload a file",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn upload_file(
        &self,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<UploadFileResult>, ErrorData> {
        let caller = caller(&parts)?;
        let link = self
            .links
            .uploads
            .issue(&caller.grant_id)
            .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
        Ok(Json(UploadFileResult {
            upload_id: link.upload_id,
            url: link.url,
            expires_at: link.expires_at,
            max_bytes: crate::uploads::MAX_UPLOAD_BYTES,
        }))
    }

    #[tool(
        title = "Send a file",
        description = "Send a file the user uploaded (upload_file's `upload_id`) as the user, \
into one chat (`chat_id` as list_chats or find_chats gave it, passed verbatim), where everyone \
in it sees it as the user's. `kind`: `photo` (a JPEG, PNG or WebP, shown as a picture), \
`document` (any file, shown with its name and size) or `voice` (OGG with Opus audio, as \
Telegram records voice messages); a file that doesn't fit its kind is an error saying which \
to use. `caption` under it, formatted like send_message's text (`format`), at most 1024 \
characters. `reply_to` a message of the same chat; in a forum, `topic` (General is 1) or a \
`reply_to` in a Topic. `dry_run: true` sends nothing and uploads nothing: it shows what would \
go where (the chat's title, Topic, the start of the message it replies to, the file's name, \
type and size, the caption as it will read and its formatting). Show that to the user before \
sending when they haven't seen it. Otherwise it is sent at once: the same file and caption to \
the same chat within 60 s is not sent again; it counts against the account's writes budget \
and the chat's limit of 5 messages a minute; delete_messages can delete it within 48 hours. A \
sent file is gone from the server; a file not uploaded yet is an error saying so. Returns \
`status` (`sent` with the `message_id` and `date`, or `preview`). An error that says to retry \
in N s, or PEER_FLOOD, means nothing was sent: never retry it on your own; tell the user.",
        annotations(
            title = "Send a file",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn send_media(
        &self,
        Extension(parts): Extension<http::request::Parts>,
        Parameters(params): Parameters<SendMediaParams>,
    ) -> Result<Json<SendMediaResult>, ErrorData> {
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
        let caption = match params.caption.as_deref() {
            None | Some("") => crate::tg::markdown::FormattedText::default(),
            Some(text) => compose::prepare_message(text, params.format.unwrap_or_default())
                .map_err(tool_error)?,
        };
        let caller = caller(&parts)?;
        let file = match self.links.uploads.file(&caller.grant_id, &params.upload_id) {
            crate::uploads::Upload::Ready(file) => file,
            crate::uploads::Upload::Waiting { expires_at } => {
                return Err(invalid(format!(
                    "nothing was uploaded through {}'s link yet: ask the user to open it and \
                     upload the file (the link works until {expires_at}), then call again",
                    params.upload_id
                )));
            }
            crate::uploads::Upload::Gone => {
                return Err(invalid(format!(
                    "no file {} for this connection: its link ended, it was sent already, or \
                     it is another connection's; call upload_file for a new link",
                    params.upload_id
                )));
            }
        };
        let media = NewMedia::new(
            chat,
            params.kind,
            file,
            caption,
            params.reply_to,
            params.topic,
        )
        .map_err(|e| invalid(e.to_string()))?;
        let described = SentFile {
            name: media.file.name.clone(),
            mime_type: media.file.mime_type.clone(),
            size_bytes: media.file.size(),
            duration_s: media.duration_s,
        };
        let caption_text = (!media.caption.text.is_empty()).then(|| media.caption.text.clone());
        if params.dry_run.unwrap_or(false) {
            let preview = caller
                .telegram
                .preview_media(&media)
                .await
                .map_err(tool_error)?;
            tracing::info!(
                grant_id = %caller.grant_id,
                chat = %preview.chat,
                size_bytes = described.size_bytes,
                "file send previewed"
            );
            return Ok(Json(SendMediaResult {
                status: SendMediaStatus::Preview,
                chat_id: chat.to_string(),
                chat_title: preview.title,
                message_id: None,
                date: None,
                topic: preview.topic,
                reply_to: preview.reply_to,
                reply_snippet: preview.reply_snippet,
                kind: params.kind,
                file: described,
                caption: caption_text,
                caption_formatting: spans(&media.caption),
            }));
        }
        let key = self
            .recent_sends
            .key(caller.account_id, chat.chat(), &media.guarded_text());
        let claim = self
            .recent_sends
            .claim(key)
            .map_err(|duplicate| refuse_duplicate(caller, &key, duplicate))?;
        let sent = caller
            .telegram
            .send_media(media)
            .await
            .map_err(tool_error)?;
        claim.sent(sent.id);
        self.links.uploads.sent(&caller.grant_id, &params.upload_id);
        if let Some(log) = &self.sent_log
            && let Err(err) = log.record_sent(caller.account_id, sent.chat, sent.id).await
        {
            tracing::warn!(error = %err, chat = %sent.chat, message_id = sent.id, "recording a sent file failed");
        }
        // Ids and sizes only: never the name, the bytes or the caption.
        tracing::info!(
            grant_id = %caller.grant_id,
            chat = %sent.chat,
            message_id = sent.id,
            kind = params.kind.name(),
            size_bytes = described.size_bytes,
            "file sent"
        );
        Ok(Json(SendMediaResult {
            status: SendMediaStatus::Sent,
            chat_id: chat.to_string(),
            chat_title: None,
            message_id: Some(sent.id),
            date: Some(rfc3339(sent.date)),
            topic: sent.topic,
            reply_to: sent.reply_to,
            reply_snippet: None,
            kind: params.kind,
            file: described,
            caption: caption_text,
            caption_formatting: Vec::new(),
        }))
    }
}

/// The caption's formatted spans, as a preview shows them.
fn spans(caption: &crate::tg::markdown::FormattedText) -> Vec<CaptionSpan> {
    use crate::tg::markdown::EntityKind;
    let units: Vec<u16> = caption.text.encode_utf16().collect();
    caption
        .entities
        .iter()
        .take(100)
        .map(|entity| {
            let start = usize::try_from(entity.offset).unwrap_or(0).min(units.len());
            let end = start
                .saturating_add(usize::try_from(entity.length).unwrap_or(0))
                .min(units.len());
            let (format, url) = match &entity.kind {
                EntityKind::Bold => ("bold", None),
                EntityKind::Italic => ("italic", None),
                EntityKind::Code => ("code", None),
                EntityKind::Pre { .. } => ("pre", None),
                EntityKind::TextUrl { url } => ("link", Some(url.clone())),
            };
            CaptionSpan {
                format,
                text: String::from_utf16_lossy(&units[start..end]),
                url,
            }
        })
        .collect()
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
