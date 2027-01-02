//! The `tg` boundary: everything the server needs from Telegram, behind traits.
//!
//! - [`Login`] / [`LoginAttempt`]: the Telegram part of the Login flow (QR login, then
//!   the Cloud password if the Account has one).
//! - [`Connector`]: turns an opened Grant into a Live client.
//! - [`Telegram`]: calls on one Account: reading, writing Drafts, sending messages,
//!   reacting and marking as read.
//!
//! Tests drive the whole server through the fakes in [`fake`]; [`grammers`] is the
//! real Telegram (QR login + Client pool).

pub mod audience;
pub mod chats;
pub mod compose;
pub mod counts;
pub mod delete;
pub mod document;
pub mod download;
pub mod drafts;
pub mod edit;
pub mod fake;
pub mod find;
pub mod folders;
pub mod grammers;
pub mod mark_read;
pub mod markdown;
pub mod media;
pub mod members;
pub mod messages;
pub mod polls;
mod pool;
pub mod reactions;
pub mod rich;
pub mod sanitise;
pub mod saved;
pub mod search;
pub mod send;
pub mod send_media;
/// Public for the acceptance harness, whose Driver and Peer keep their logins in
/// the same snapshot format (ADR-0009).
pub mod session;
pub mod topics;
pub mod transcribe;
pub mod view;
pub mod wait;

pub use fake::{FakeConnector, FakeLogin, FakePassword, FakeTelegram};

use std::{fmt, sync::Arc, time::Duration};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    limits::{MethodClass, WriteLimit},
    sessions::{GrantId, OpenedGrant},
};

/// The Telegram Account a Grant reads on behalf of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Account {
    /// Telegram user id.
    pub id: i64,
    pub first_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
    /// Public @username, without the `@`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

impl Account {
    pub fn display_name(&self) -> String {
        match &self.last_name {
            Some(last) => format!("{} {last}", self.first_name),
            None => self.first_name.clone(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TgError {
    /// Telegram is unreachable or answered with something we can't use.
    #[error("telegram request failed: {0}")]
    Upstream(String),
    /// The stored Telegram session can't be used (corrupt, or logged out elsewhere).
    #[error("telegram session is not usable: {0}")]
    BadSession(String),
    /// The Cloud password didn't match.
    #[error("the cloud password is wrong")]
    WrongPassword,
    /// Telegram's `FLOOD_WAIT`: nothing of `class` may be retried before `seconds`
    /// pass. Other classes of the same Account are not blocked by it.
    #[error("telegram asks to wait {seconds} s")]
    FloodWait { seconds: u32, class: MethodClass },
    /// Our own per-Account request budget is used up; retry after `seconds`.
    #[error("this account's request budget is used up; retry in {seconds} s")]
    RateLimited { seconds: u32 },
    /// A write refused by our Writes budget or a Chat's Send cap (ADR-0005):
    /// nothing reached Telegram; retry after `seconds`. Writes are never queued.
    #[error("too many writes ({}); retry in {seconds} s", limit.name())]
    WritesLimited { seconds: u32, limit: WriteLimit },
    /// Telegram's `SLOWMODE_WAIT_X`: the group is in slow mode, and this
    /// member may send its next message there in `seconds`. Limits one Chat,
    /// not the Account; never retried.
    #[error("this chat is in slow mode; the next message may go in {seconds} s")]
    SlowMode { seconds: u32 },
    /// Telegram's `PEER_FLOOD`: the Account is limited for spam and may not
    /// write there now. Not a wait: never retried.
    #[error("telegram limits this account for spam (PEER_FLOOD)")]
    PeerFlood,
    /// The caller passed something malformed (bad chat id, foreign cursor).
    #[error("{0}")]
    InvalidInput(String),
    /// Telegram refused to transcribe message `message_id`
    /// (`messages.transcribeAudio`): the caller's to know, like
    /// [`TgError::InvalidInput`], and kept apart so the server's own
    /// speech-to-text (#59, ADR-0006) can tell when Telegram can't.
    #[error("{}", refusal.message(*message_id))]
    TranscriptionRefused {
        refusal: transcribe::Refusal,
        message_id: i32,
    },
    /// The server's own speech-to-text (#59) is busy with other messages,
    /// its queue full: nothing was done; retry after `seconds`.
    #[error("the server's speech-to-text is busy; retry in {seconds} s")]
    SttBusy { seconds: u32 },
}

/// Access to one Account: reading, and the writes its Grant's Scopes allow
/// (the MCP layer checks those before calling a write).
#[async_trait::async_trait]
pub trait Telegram: Send + Sync + 'static {
    async fn whoami(&self) -> Result<Account, TgError>;

    /// The Account's Chat folders, in the user's order
    /// (`messages.getDialogFilters`): neither the Archive nor the "All chats"
    /// entry is one.
    async fn chat_folders(&self) -> Result<Vec<folders::ChatFolder>, TgError>;

    /// One page of the Account's Chats in the main list or the Archive: pinned
    /// first on the first page, then most recent first, each Chat once. At most
    /// `query.limit` Chats, and `next_cursor` continues right after the last
    /// one, so callers must not cut the page. `query.cursor` is a
    /// `next_cursor` from a previous page (it also decides `archived`). With
    /// `unread_only`, only unread Chats, scanned for by [`chats::list_chats`].
    /// With `chat_folder`, the Chats of that Chat folder instead
    /// ([`folders::list_folder_chats`]).
    async fn list_chats(&self, query: chats::ChatsQuery) -> Result<chats::ChatPage, TgError>;

    /// Messages of one Chat, newest first, within `query`'s bounds.
    async fn get_messages(
        &self,
        chat: chats::ChatRef,
        query: messages::HistoryQuery,
    ) -> Result<messages::MessagePage, TgError>;

    /// Message `message_id` of `chat` alone, its text whole
    /// ([`messages::read_one`]): one `getMessages` call for the ids around
    /// it, so a message in an album also names the album's other messages
    /// and, when it has none of its own, the album's caption. Not in this
    /// Chat is [`TgError::InvalidInput`] ([`messages::no_such_message`]).
    /// Nothing is marked read.
    async fn read_message(
        &self,
        chat: chats::ChatRef,
        message_id: i32,
    ) -> Result<messages::MessagePage, TgError>;

    /// The comments of channel `chat`'s post `post`: the replies to its copy
    /// in the channel's discussion group (`messages.getDiscussionMessage`), paged
    /// newest first like a history with `query`'s `limit` and `before_id`
    /// (`messages.getReplies`). The page is the group's, with `comments_of`
    /// naming the post. A post without a discussion is
    /// [`TgError::InvalidInput`].
    async fn get_comments(
        &self,
        chat: chats::ChatRef,
        post: i32,
        query: messages::HistoryQuery,
    ) -> Result<messages::MessagePage, TgError>;

    /// Who read the Account's message `message_id` of `chat` and who
    /// reacted to it ([`audience::assemble`]): the read receipt only for its
    /// `own` message (`messages.getOutboxReadDate` in a private chat,
    /// `messages.getMessageReadParticipants` in a group), and one page of
    /// `messages.getMessageReactionsList`. Telegram's refusals become the
    /// answer's [`audience::Unknown`] reasons; nothing is marked read.
    async fn audience(
        &self,
        chat: chats::ChatRef,
        message_id: i32,
        own: bool,
        page: audience::ReactionsPage,
    ) -> Result<audience::Audience, TgError>;

    /// Details of one Chat: title, type, @username, description, member count;
    /// for a user, the profile Telegram shows the Account
    /// ([`chats::user_info`]), without `common_chats`.
    async fn get_chat_info(&self, chat: chats::ChatRef) -> Result<chats::ChatInfo, TgError>;

    /// How many messages of each kind `chat` has, or with `topic` that Topic
    /// of a forum ([`counts::assemble`]: one `messages.getSearchCounters`).
    /// `topic` on a Chat that is no forum is [`TgError::InvalidInput`].
    async fn message_counts(
        &self,
        chat: chats::ChatRef,
        topic: Option<i32>,
    ) -> Result<counts::MessageCounts, TgError>;

    /// The groups and channels the Account shares with a user
    /// (`messages.getCommonChats`), at most `limit`
    /// ([`find::MAX_COMMON_CHATS`]). Not a user is [`TgError::InvalidInput`].
    async fn common_chats(
        &self,
        user: chats::ChatRef,
        limit: usize,
    ) -> Result<find::FoundChats, TgError>;

    /// Telegram's recommended similar channels of a channel
    /// (`channels.getChannelRecommendations`) or similar bots of a bot
    /// (`bots.getBotRecommendations`), at most `limit`
    /// ([`find::MAX_SIMILAR`]), groups and channels the Account isn't in
    /// marked `joined: false`. Another kind of Chat is
    /// [`TgError::InvalidInput`].
    async fn similar_chats(
        &self,
        chat: chats::ChatRef,
        limit: usize,
    ) -> Result<find::FoundChats, TgError>;

    /// One page of a group's, supergroup's or channel's members
    /// ([`members::get_members`]): Telegram's listing for a supergroup or
    /// channel, ours over the whole list for a basic group and for admins. A
    /// user is [`TgError::InvalidInput`], and so is a Chat whose members
    /// Telegram doesn't show the Account.
    async fn get_members(
        &self,
        query: members::MembersQuery,
    ) -> Result<members::MemberPage, TgError>;

    /// One page of Search hits, Telegram's search across the Account's Chats or
    /// in one of them, newest first. At most `query.limit` hits; `next_cursor`
    /// continues right after the last one.
    async fn search_messages(
        &self,
        query: search::SearchQuery,
    ) -> Result<search::SearchPage, TgError>;

    /// What `query` (trimmed) names ([`find::find`]): words find the
    /// Account's own Chats and contacts whose name, title or @username
    /// matches, in Telegram's order, each once, at most `limit`; a whole
    /// `@username` or a t.me link also resolves a public Chat the Account
    /// isn't in (`joined: false`), a message link adds the message's id, an
    /// invite link is previewed. Nothing is ever joined.
    /// With `public`, words also list Telegram's global matches after the
    /// Account's own (#166).
    async fn find_chats(
        &self,
        query: &str,
        limit: usize,
        public: bool,
    ) -> Result<find::FoundChats, TgError>;

    /// The file of message `message_id`'s media in a Chat, fetched by id
    /// ([`download::locate`]): what it is (as get_messages describes it),
    /// its size and where it is. Not found, no media, or media without a
    /// file is [`TgError::InvalidInput`].
    async fn media_file(
        &self,
        chat: chats::ChatRef,
        message_id: i32,
    ) -> Result<download::MediaFile, TgError>;

    /// Message `message_id` of a Chat and, when it is in an album, the
    /// album's other messages, each with what a view can show of its media
    /// ([`view::locate_album`]: one `getMessages` call for the ids around
    /// it). Not found or no media is [`TgError::InvalidInput`].
    async fn media_album(
        &self,
        chat: chats::ChatRef,
        message_id: i32,
    ) -> Result<view::Album, TgError>;

    /// Telegram's transcription of message `message_id`'s voice message or
    /// video message ([`transcribe::transcribe`]): one `getMessages` for it
    /// (the Chat's own message only), then one `messages.transcribeAudio`
    /// (method class Transcribe), then the final text from Telegram's
    /// updates until `deadline`, else [`transcribe::Transcript::Pending`].
    /// Another kind of media is [`TgError::InvalidInput`] without asking
    /// Telegram, and so is Telegram's refusal ([`transcribe::Refusal`]).
    async fn transcribe(
        &self,
        chat: chats::ChatRef,
        message_id: i32,
        deadline: tokio::time::Instant,
    ) -> Result<transcribe::Transcription, TgError>;

    /// One `upload.getFile` call, in method class Files: through the
    /// Account's limiter, its `FLOOD_WAIT` honoured. [`download::Download`]
    /// makes these calls.
    async fn get_file(
        &self,
        request: download::FileRequest,
    ) -> Result<download::FilePart, download::FileError>;

    /// The Account's Drafts, newest first ([`drafts::assemble`]): one
    /// `messages.getAllDrafts` call.
    async fn get_drafts(&self) -> Result<drafts::Drafts, TgError>;

    /// A place among the Grant's waiters for newer messages, subscribed to
    /// the Live client's [`wait::MessageFeed`] from now on: a hint of where
    /// each new message Telegram pushes is, and when the client goes away.
    /// More than [`wait::MAX_WAITERS`] at once is [`TgError::InvalidInput`].
    fn watch_messages(&self) -> Result<wait::Watch, TgError>;

    /// Put `draft` in its Chat's input field on all the Account's devices
    /// (`messages.saveDraft`, method class Writes, so it spends the Writes
    /// budget), replacing the Draft there; empty text clears it. Where it
    /// goes is [`compose::place`]'s rule. Any Chat of the Account's; a Chat
    /// it doesn't have, or can't write in, is [`TgError::InvalidInput`].
    async fn save_draft(&self, draft: drafts::NewDraft) -> Result<drafts::SavedDraft, TgError>;

    /// Spend one write of the Account's Writes budget on an action that
    /// isn't an MTProto request (#220: deploying, running or migrating a
    /// bot on Telegram Serverless), named `what` in logs. Over the budget,
    /// or in a Writes `FLOOD_WAIT`, it fails with the wait and nothing may
    /// be done. Neither the Send cap nor the duplicate guard apply.
    async fn spend_write(&self, what: &'static str) -> Result<(), TgError> {
        let _ = what;
        Ok(())
    }

    /// Send `message` as the Account (`messages.sendMessage`, method class
    /// Writes, counted against its Chat's Send cap when it goes to Telegram).
    /// Where it goes is [`compose::place`]'s rule, as for a Draft. A
    /// `random_id` Telegram already has is [`send::already_sent`]: never sent
    /// twice. Which Chats may be written to is Telegram's to say (ADR-0010).
    async fn send_message(&self, message: send::NewMessage) -> Result<send::SentMessage, TgError>;

    /// Set the Account's reaction on one message (`messages.sendReaction`,
    /// method class Writes, not counted against the Chat's Send cap),
    /// replacing its previous one there; `emoji: None` removes it. The emoji
    /// must be one of Telegram's standard reactions
    /// ([`reactions::standard`], against Telegram's list, fetched once per
    /// Live client); setting the reaction already there is no error. A Chat
    /// that doesn't allow it, or a message it doesn't have, is
    /// [`TgError::InvalidInput`].
    async fn react(&self, reaction: reactions::NewReaction) -> Result<reactions::Reacted, TgError>;

    /// Mark a Chat read up to a message, or its latest
    /// (`messages.readHistory` / `channels.readHistory`), or with `topic`
    /// only that Topic of a forum (`messages.readDiscussion`, up to the
    /// Topic's latest message unless `up_to` says otherwise). Method class
    /// Writes, not counted against the Chat's Send cap. `topic` on a Chat
    /// that is no forum, or a Topic it doesn't have, is
    /// [`TgError::InvalidInput`].
    ///
    /// With `mentions` / `reactions` it also clears the Chat's (or the
    /// Topic's) unread mentions (`messages.readMentions`) and unread
    /// reactions (`messages.readReactions`), each a write of its own.
    async fn mark_read(&self, read: mark_read::MarkRead) -> Result<mark_read::MarkedRead, TgError>;

    /// Replace the text of the Account's own message (`messages.editMessage`,
    /// method class Writes, not counted against the Chat's Send cap): a text
    /// message only, never a caption or media. The same text again is
    /// `changed: false`, no error. Another's message, a media message, a
    /// message past Telegram's edit window or a message the Chat doesn't
    /// have is [`TgError::InvalidInput`] saying nothing changed.
    async fn edit_message(&self, edit: edit::EditMessage) -> Result<edit::Edited, TgError>;

    /// Pin or unpin one message (`messages.updatePinnedMessage`, method
    /// class Writes, not counted against the Chat's Send cap), silently
    /// unless `notify`; in a private chat for both sides. No right to pin
    /// there, or a message the Chat doesn't have, is
    /// [`TgError::InvalidInput`] saying nothing changed.
    async fn pin_message(&self, pin: edit::PinMessage) -> Result<edit::Pinned, TgError>;

    /// Delete messages of one Chat for everyone (`messages.deleteMessages`,
    /// or `channels.deleteMessages` in a channel or supergroup; method class
    /// Writes, not counted against the Chat's Send cap). The caller has
    /// checked they are the Account's own, sent through this server (#210).
    /// No right to delete there is [`TgError::InvalidInput`] saying nothing
    /// was deleted.
    async fn delete_messages(
        &self,
        delete: delete::DeleteMessages,
    ) -> Result<delete::Deleted, TgError>;

    /// Send a poll as the Account (`messages.sendMedia` with
    /// `inputMediaPoll`, method class Writes, counted against its Chat's Send
    /// cap), placed like a message ([`compose::place`]; no reply). A
    /// `random_id` Telegram already has is [`send::already_sent`]. Never a
    /// quiz.
    async fn send_poll(&self, poll: polls::NewPoll) -> Result<send::SentMessage, TgError>;

    /// Vote in the poll of one message (`messages.sendVote`, method class
    /// Writes, not counted against the Send cap) after checking it against
    /// the poll ([`polls::ballot`]): a quiz, a closed poll, an option it
    /// doesn't have or several in a single-choice poll is
    /// [`TgError::InvalidInput`] and nothing is voted. No options retracts
    /// the vote.
    async fn vote(&self, vote: polls::Vote) -> Result<polls::Voted, TgError>;

    /// Where `media` would go, placed as [`Self::send_media`] would place it,
    /// with the Chat's title and the start of the message it replies to
    /// (#191's `dry_run`). Reads only: nothing is uploaded or sent.
    async fn preview_media(
        &self,
        media: &send_media::NewMedia,
    ) -> Result<send_media::MediaPreview, TgError>;

    /// Send a file as the Account (#212): its bytes with
    /// `upload.saveFilePart` (method class Files), then `messages.sendMedia`
    /// (Writes, counted against the Chat's Send cap), placed like a message.
    /// A `random_id` Telegram already has is [`send::already_sent`].
    async fn send_media(&self, media: send_media::NewMedia) -> Result<send::SentMessage, TgError>;
}

/// Turns a Grant opened with a valid Token into a Live client for its Account.
/// Takes the Grant: a new Live client keeps it (and its Session key) for as long
/// as it lives, to re-seal the Telegram session if it changes.
#[async_trait::async_trait]
pub trait Connector: Send + Sync + 'static {
    async fn connect(&self, grant: OpenedGrant) -> Result<Arc<dyn Telegram>, TgError>;

    /// End the Grant's Telegram session (`auth.logOut`, so it leaves the Account's
    /// Active sessions) and drop its Live client. A session Telegram already
    /// considers dead counts as logged out.
    async fn log_out(&self, grant: OpenedGrant) -> Result<(), TgError>;

    /// Best effort for a Grant revoked without a Token (a stolen refresh Token,
    /// ADR-0003): if the Client pool holds its Live client, drop it and end its
    /// Telegram session (`auth.logOut`) with the session in its memory. `Ok(false)`
    /// when there is none: nothing is called, and the Telegram session stays in
    /// the Account's Active sessions, since only a Token could open it. Once
    /// evicted, the Live client is gone even if logging out fails.
    async fn evict_and_log_out(&self, grant_id: &GrantId) -> Result<bool, TgError>;

    /// End a Telegram session the Login flow just made that no Grant holds
    /// (`auth.logOut`), such as the one `/forget` logs in with to check who
    /// asks. A session Telegram already considers dead counts as logged out.
    async fn log_out_login(&self, logged_in: LoggedIn) -> Result<(), TgError>;

    /// Graceful shutdown, once the HTTP server has stopped: close every Live client
    /// and re-seal each Telegram session that changed while it was live. Failures
    /// are logged (Grant ids only), not returned: the process is exiting anyway.
    /// Call it through [`shut_down`], which bounds how long it may take.
    async fn shutdown(&self);

    /// How many Live clients the Client pool holds now: a number for the `stats` line.
    fn live_clients(&self) -> usize {
        0
    }
}

/// How long graceful shutdown waits for [`Connector::shutdown`]. Docker gives a
/// container 10 s between SIGTERM and SIGKILL unless told otherwise (Kamal's
/// `stop_timeout`); re-sealing normally takes milliseconds.
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Run [`Connector::shutdown`], giving up after `within` so a hung save can't
/// block exit. Returns whether it finished in time.
pub async fn shut_down(connector: &dyn Connector, within: Duration) -> bool {
    let finished = tokio::time::timeout(within, connector.shutdown())
        .await
        .is_ok();
    if !finished {
        tracing::warn!(
            timeout_s = within.as_secs(),
            "flushing the client pool timed out; unsaved telegram session changes are lost"
        );
    }
    finished
}

/// Starts the Telegram part of a Login flow.
#[async_trait::async_trait]
pub trait Login: Send + Sync + 'static {
    async fn start(&self) -> Result<Box<dyn LoginAttempt>, TgError>;
}

/// One in-progress Telegram login, driven by the login page polling it.
#[async_trait::async_trait]
pub trait LoginAttempt: Send + 'static {
    /// Advance as far as possible without user input and report where we are.
    async fn poll(&mut self) -> Result<LoginState, TgError>;

    /// Check the Cloud password once [`LoginState::PasswordNeeded`] was reported.
    /// Takes the password so it is wiped as soon as the check is over; it is never
    /// stored or logged. A wrong one is [`TgError::WrongPassword`] and may be retried.
    async fn submit_password(&mut self, password: Zeroizing<String>) -> Result<LoggedIn, TgError>;
}

pub enum LoginState {
    /// Show this `tg://login?token=…` URL as a QR code and keep polling.
    WaitingForScan { qr_url: String },
    /// Scanned, but the Account has a Cloud password: ask for it (with its hint).
    PasswordNeeded { hint: Option<String> },
    /// Done: the Account and its fresh Telegram session.
    LoggedIn(LoggedIn),
}

/// The result of a finished login. The session bytes are wiped on drop.
pub struct LoggedIn {
    pub account: Account,
    pub telegram_session: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for LoggedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoggedIn")
            .field("account_id", &self.account.id)
            .field(
                "telegram_session",
                &format_args!("<{} bytes>", self.telegram_session.len()),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connector whose shutdown never finishes (e.g. the database hangs).
    struct Hung;

    #[async_trait::async_trait]
    impl Connector for Hung {
        async fn connect(&self, _: OpenedGrant) -> Result<Arc<dyn Telegram>, TgError> {
            unreachable!()
        }
        async fn log_out(&self, _: OpenedGrant) -> Result<(), TgError> {
            unreachable!()
        }
        async fn evict_and_log_out(&self, _: &GrantId) -> Result<bool, TgError> {
            unreachable!()
        }
        async fn log_out_login(&self, _: LoggedIn) -> Result<(), TgError> {
            unreachable!()
        }
        async fn shutdown(&self) {
            std::future::pending::<()>().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_shutdown_is_cut_off() {
        let started = tokio::time::Instant::now();
        let finished =
            tokio::time::timeout(2 * SHUTDOWN_TIMEOUT, shut_down(&Hung, SHUTDOWN_TIMEOUT))
                .await
                .expect("shut_down gives up on its own");
        assert!(!finished);
        assert_eq!(started.elapsed(), SHUTDOWN_TIMEOUT);
    }

    #[tokio::test]
    async fn a_finished_shutdown_is_reported() {
        let connector = FakeConnector::default();
        assert!(shut_down(&connector, SHUTDOWN_TIMEOUT).await);
        assert_eq!(connector.shutdowns(), 1);
    }
}
