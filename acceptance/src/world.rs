//! The `World` seam: everything the harness knows about the outside.
//!
//! A scenario talks to the server under test over HTTP and MCP, and to
//! Telegram only through the Driver and the Peer. The Fake world puts the real
//! server on a fake Telegram in-process; the Real world puts it on real
//! Telegram, logged into by the Test account and the Peer.

use std::{any::Any, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use tg_mcp::tg::chats::ChatRef;
use zeroize::Zeroizing;

/// Where the server under test answers.
#[derive(Debug, Clone)]
pub struct Server {
    /// Scheme, host and port, without a trailing slash.
    pub base: String,
}

impl Server {
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

/// A Telegram account the harness is logged into: the Test account (through
/// the Driver) or the Peer.
#[async_trait]
pub trait Party: Send + Sync {
    /// The account's Telegram user id.
    async fn account_id(&self) -> Result<i64>;

    /// Accepts a QR login, as the account's phone does when it scans
    /// `tg://login?token=…` (`auth.acceptLoginToken`).
    async fn accept_login(&self, qr_url: &str) -> Result<()>;
}

/// A Draft as Telegram holds it, read by the Driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenDraft {
    pub text: String,
    pub entities: Vec<SeenEntity>,
    /// The message it replies to, if any.
    pub reply_to: Option<i32>,
}

/// What a formatting entity does: the kinds the server's Markdown makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityKind {
    Bold,
    Italic,
    Code,
    Pre,
    TextUrl,
    /// Any other kind Telegram holds.
    Other,
}

/// A formatting entity, offsets in UTF-16 code units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenEntity {
    pub kind: EntityKind,
    pub offset: usize,
    pub length: usize,
    pub url: Option<String>,
}

impl SeenEntity {
    /// The part of `text` this entity covers.
    pub fn covers(&self, text: &str) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        let end = (self.offset + self.length).min(units.len());
        String::from_utf16_lossy(&units[self.offset.min(end)..end])
    }
}

/// A message as Telegram holds it on the Test account, read by the Driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenMessage {
    pub text: String,
    pub entities: Vec<SeenEntity>,
    /// The forum Topic it is in; `None` in General and outside forums.
    pub topic: Option<i32>,
    /// The message it replies to, not counting the Topic it is in.
    pub reply_to: Option<i32>,
}

/// A poll as one side sees it (#211).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenPoll {
    pub question: String,
    pub options: Vec<String>,
    pub multiple: bool,
    pub anonymous: bool,
    pub quiz: bool,
    /// The options this side voted for, in the poll's order.
    pub chosen: Vec<usize>,
}

/// A file as the Peer sees it (#212).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenFile {
    /// `photo`, `document` or `voice`.
    pub kind: String,
    /// A document's file name.
    pub name: Option<String>,
    /// A document's size in bytes.
    pub size: Option<u64>,
    /// A voice message's length.
    pub duration_s: Option<u32>,
}

/// How far the Test account has read a chat (or a forum Topic).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadState {
    /// The newest message marked read (`read_inbox_max_id`).
    pub up_to: i32,
    /// The unread badge, where the world can tell.
    pub unread: Option<i32>,
}

/// A public bot, read by the Driver.
#[derive(Debug, Clone)]
pub struct PublicBot {
    /// As the server names it.
    pub chat_id: String,
    /// Its commands' names in its order (`bot_info.commands`), where the
    /// world can tell.
    pub commands: Option<Vec<String>>,
}

/// A dialog's unseen mentions and reactions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnreadCounts {
    pub mentions: u64,
    pub reactions: u64,
}

/// The Peer's view of A: how far its messages are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxRead {
    /// The Peer's newest message the Test account read (`read_outbox_max_id`).
    pub read_up_to: i32,
    /// The Peer's newest message in A.
    pub newest: i32,
    /// What Telegram says of the newest one's read date, for a failure's
    /// message: `read`, or the RPC error it answers.
    pub newest_read_date: String,
}

impl OutboxRead {
    pub fn all_read(&self) -> bool {
        self.read_up_to >= self.newest
    }
}

/// A file the Peer sends to the Test account: as a document (with its file
/// name and MIME type), or as a photo.
#[derive(Debug, Clone)]
pub struct PeerFile {
    pub name: &'static str,
    pub mime_type: &'static str,
    pub bytes: Vec<u8>,
    pub photo: bool,
}

/// Where the Peer writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerPlace {
    /// Its private chat with the Test account (fixture A).
    A,
    /// A Topic of the forum fixture (1: General).
    Forum { topic: i32 },
    /// The group G, which the Test account administers.
    G,
}

/// The harness's own login to the Test account: it stands in for the phone.
#[async_trait]
pub trait Driver: Party {
    /// The Draft in `chat` (a chat id as the server issues it), in `topic`
    /// for a forum, as Telegram holds it on the Test account.
    async fn draft(&self, chat: &str, topic: Option<i32>) -> Result<Option<SeenDraft>>;

    /// Saves the newest of the latest messages of `chat` reading exactly
    /// `text` to Saved Messages, as the phone's "Forward → Saved Messages"
    /// does; the copy's id in Saved Messages, or `None` where the world
    /// takes no messages at run time.
    async fn save_to_saved(&self, chat: &str, text: &str) -> Result<Option<i32>> {
        let _ = (chat, text);
        Ok(None)
    }

    /// The public bot `@username` as the server names it (`user:N~H`, the
    /// Test account's access hash), found as the phone finds it
    /// (`contacts.resolveUsername`), with its commands as Telegram holds
    /// them.
    async fn public_bot(&self, username: &str) -> Result<PublicBot> {
        bail!("this world can't find @{username}")
    }

    /// When `user` joined `chat` as Telegram tells the Test account (its
    /// participant's `date`), Unix seconds; `None` where it gives none or
    /// the world can't tell.
    async fn joined(&self, chat: &str, user: i64) -> Result<Option<i64>> {
        let _ = (chat, user);
        Ok(None)
    }

    /// Writes plain `text` in `chat` as the Test account, from another app;
    /// the message's id, or `None` where the world takes no messages at run
    /// time.
    async fn say(&self, chat: &str, text: &str) -> Result<Option<i32>> {
        let _ = (chat, text);
        Ok(None)
    }

    /// The id of the chat Telegram files message `id` of Saved Messages
    /// under (`saved_peer_id`), or `None` where the world can't tell.
    async fn saved_peer_of(&self, id: i32) -> Result<Option<i64>> {
        let _ = id;
        Ok(None)
    }

    /// `chat`'s unseen mentions and reactions as Telegram counts them on the
    /// Test account's dialog, or `None` where the world can't tell.
    async fn unread_counts(&self, chat: &str) -> Result<Option<UnreadCounts>> {
        let _ = chat;
        Ok(None)
    }

    /// Marks `chat`'s mentions and reactions seen, as the phone does when
    /// the user opens them (`messages.readMentions` / `readReactions`):
    /// the harness's reset, never the server's. Returns false where the
    /// world can't.
    async fn see_unread(&self, chat: &str) -> Result<bool> {
        let _ = chat;
        Ok(false)
    }

    /// Writes plain `text` to the bot `@username` as the Test account, then
    /// waits up to `wait` for the bot's reply holding `expect` among the
    /// chat's latest messages: whether it came, or `None` where the world
    /// can't write to a bot.
    async fn ask_bot(
        &self,
        username: &str,
        text: &str,
        expect: &str,
        wait: Duration,
    ) -> Result<Option<bool>> {
        let _ = (username, text, expect, wait);
        Ok(None)
    }

    /// Types a Draft into `chat` as another app would (plain text).
    async fn type_draft(&self, chat: &str, text: &str) -> Result<()>;

    /// Deletes message `id` the Test account sent in `chat` (A or a basic
    /// group: private-chat ids), for everyone.
    async fn delete_message(&self, chat: &str, id: i64) -> Result<()>;

    /// How many "Unofficial MCP Server" sessions created since `since` (Unix
    /// seconds) the Test account still has.
    async fn server_sessions_since(&self, since: i64) -> Result<usize>;

    /// Message `id` of `chat` as Telegram holds it, if it exists.
    async fn message(&self, chat: &str, id: i64) -> Result<Option<SeenMessage>>;

    /// The poll of message `id` of `chat` as the Test account sees it, or
    /// `None` when it is no poll (or the world can't tell).
    async fn poll(&self, chat: &str, id: i64) -> Result<Option<SeenPoll>> {
        let _ = (chat, id);
        Ok(None)
    }

    /// The Test account's own reaction on message `id` of `chat`, if any.
    async fn my_reaction(&self, chat: &str, id: i64) -> Result<Option<String>>;

    /// Whether message `id` of `chat` is pinned, as Telegram flags it, or
    /// `None` where the world can't tell.
    async fn pinned(&self, chat: &str, id: i64) -> Result<Option<bool>> {
        let _ = (chat, id);
        Ok(None)
    }

    /// The id of the newest of `chat`'s latest service messages that say
    /// message `id` was pinned, or `None` where there is none or the world
    /// keeps none. (Telegram flags none of them `silent`, notifying or not.)
    async fn pin_notice(&self, chat: &str, id: i64) -> Result<Option<i32>> {
        let _ = (chat, id);
        Ok(None)
    }

    /// How far the Test account has read `chat`, or its forum `topic`.
    async fn read_state(&self, chat: &str, topic: Option<i32>) -> Result<ReadState>;

    /// Shows the Test account online (`account.updateStatus`), as an open
    /// Telegram app does. Returns false where the world can't.
    async fn go_online(&self) -> Result<bool> {
        Ok(false)
    }

    /// Sets which reactions `chat` (a group the Test account administers)
    /// allows: only `only`, or none. Returns false where the world can't.
    async fn allow_reactions(&self, chat: &str, only: Option<&str>) -> Result<bool> {
        let _ = (chat, only);
        Ok(false)
    }

    /// The text of the Draft in the Test account's Saved Messages, if any.
    async fn saved_draft(&self) -> Result<Option<String>>;

    /// Replaces the Draft in Saved Messages (`""` clears it).
    async fn set_saved_draft(&self, text: &str) -> Result<()>;

    /// Ends the Test account's "Unofficial MCP Server" sessions created since
    /// `since` (Unix seconds) that a run left behind; returns how many. Telegram
    /// refuses this for 24 hours after the Driver's own login, which is fine.
    async fn end_server_sessions(&self, since: i64) -> Result<usize> {
        let _ = since;
        Ok(0)
    }
}

/// The second account, the other side of the Test account's Chats.
#[async_trait]
pub trait Peer: Party {
    /// Writes `text` to the Test account in their private chat (fixture A).
    async fn say_to_test_account(&self, test_account: i64, text: &str) -> Result<()>;

    /// Whether the Test account's latest messages to the Peer (in A) include
    /// one reading exactly `text`.
    async fn received_from_test_account(&self, test_account: i64, text: &str) -> Result<bool>;

    /// The newest of the Test account's latest messages to the Peer (in A)
    /// reading exactly `text`: whether the Peer sees it marked edited, or
    /// `None` when there is none.
    async fn edited_from_test_account(&self, test_account: i64, text: &str)
    -> Result<Option<bool>>;

    /// Writes plain `text` in `place`; the message's id as the Peer sees it,
    /// or `None` where the world takes no messages at run time.
    async fn post(&self, test_account: i64, place: PeerPlace, text: &str) -> Result<Option<i32>>;

    /// Writes `text` in `place` mentioning the Test account by name (a
    /// mention entity over the whole text, as an app's @-mention of someone
    /// without a username makes); its id as the Peer sees it, or `None`
    /// where the world takes no messages at run time.
    async fn mention(&self, test_account: i64, place: PeerPlace, text: &str)
    -> Result<Option<i32>>;

    /// Sets the Peer's reaction `emoji` on the newest of the latest messages
    /// in `place` reading exactly `text`. False where the world takes no
    /// reactions at run time.
    async fn react_to(
        &self,
        test_account: i64,
        place: PeerPlace,
        text: &str,
        emoji: &str,
    ) -> Result<bool>;

    /// Reads `place` up to its newest message, as the Peer's phone does when
    /// it opens the chat (`messages.readHistory`). False where the world
    /// can't.
    async fn read_place(&self, test_account: i64, place: PeerPlace) -> Result<bool>;
    /// Sends `file` in `place`; the message's id as the Peer sees it, or
    /// `None` where the world takes no messages at run time.
    async fn send_file_to(
        &self,
        test_account: i64,
        place: PeerPlace,
        file: &PeerFile,
    ) -> Result<Option<i32>>;

    /// Sends `photos` in `place` as one album, `caption` on the part at
    /// `caption_at` only (as an app does when the caption is typed under
    /// another photo than the first); the parts' ids as the Peer sees them,
    /// oldest first, or `None` where the world takes no messages at run
    /// time.
    async fn send_album(
        &self,
        test_account: i64,
        place: PeerPlace,
        photos: &[PeerFile],
        caption_at: usize,
        caption: &str,
    ) -> Result<Option<Vec<i32>>>;

    /// Sends `file` to the Test account in A; the message's id as the Peer
    /// sees it, or `None` where the world takes no messages at run time.
    async fn send_file(&self, test_account: i64, file: &PeerFile) -> Result<Option<i32>>;
    /// Sends `clip` to the Test account in their private chat (fixture A),
    /// as Telegram's apps send a voice message or a video message; its id
    /// as the Peer sees it, or `None` where the world takes no messages at
    /// run time.
    async fn post_clip(&self, test_account: i64, clip: Clip) -> Result<Option<i32>>;

    /// The Peer's id of the newest of `place`'s latest messages that is a
    /// poll asking exactly `question`, with the poll as the Peer sees it;
    /// `None` when there is none, or where the world takes no messages at
    /// run time.
    async fn find_poll(
        &self,
        test_account: i64,
        place: PeerPlace,
        question: &str,
    ) -> Result<Option<(i32, SeenPoll)>> {
        let _ = (test_account, place, question);
        Ok(None)
    }

    /// The file of the newest of `place`'s latest messages from the Test
    /// account whose caption is exactly `caption`; `None` when there is none.
    async fn file_from_test_account(
        &self,
        test_account: i64,
        place: PeerPlace,
        caption: &str,
    ) -> Result<Option<SeenFile>> {
        let _ = (test_account, place, caption);
        Ok(None)
    }

    /// Votes for `option` (an index) in the poll of the Peer's message `id`
    /// of `place`.
    async fn vote_in(
        &self,
        test_account: i64,
        place: PeerPlace,
        id: i32,
        option: usize,
    ) -> Result<()> {
        let _ = (test_account, place, id, option);
        Ok(())
    }

    /// Sends a two-option quiz asking `question` in `place` (the first option
    /// correct); its id as the Peer sees it, or `None` where the world takes
    /// no messages at run time.
    async fn post_quiz(
        &self,
        test_account: i64,
        place: PeerPlace,
        question: &str,
    ) -> Result<Option<i32>> {
        let _ = (test_account, place, question);
        Ok(None)
    }

    /// Deletes the Peer's own messages `ids` (its ids, as [`Peer::post`]
    /// gave them) in `place`, for everyone.
    async fn delete_posts(&self, test_account: i64, place: PeerPlace, ids: &[i32]) -> Result<()>;

    /// How far the Test account has read what the Peer wrote in A (two
    /// ticks), or `None` where the world can't tell.
    async fn read_by_test_account(&self, test_account: i64) -> Result<Option<OutboxRead>>;
}

/// Speech the Peer can send (#59): eleven seconds of JFK's inaugural
/// address (public domain), "…ask not what your country can do for you,
/// ask what you can do for your country."
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clip {
    /// A voice message: Opus in Ogg, 48 kHz mono.
    Voice,
    /// A video message (round): MP4, H.264 240×240 with AAC sound.
    Round,
}

impl Clip {
    /// How long it is, in whole seconds.
    pub const DURATION_S: i32 = 11;

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Clip::Voice => include_bytes!("../fixtures/voice-ask-not.ogg"),
            Clip::Round => include_bytes!("../fixtures/round-ask-not.mp4"),
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            Clip::Voice => "voice-ask-not.ogg",
            Clip::Round => "round-ask-not.mp4",
        }
    }
}

/// Who logs in through the Login flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The Test account, with its Cloud password.
    TestAccount,
    /// The Peer, which has no Cloud password.
    Peer,
}

/// The server under test as the harness started it: stopped and started
/// again on the same port and database with other variables, as an operator
/// changing a switch such as `TG_MCP_WRITES` does. Its Grants survive.
#[async_trait]
pub trait Restart: Send + Sync {
    /// Restarts the server with `env` over the variables it started with
    /// (`[]`: as the run started it); returns once it answers `/healthz`.
    /// Every MCP session open on it ends: open new ones after.
    async fn restart(&self, env: &[(&str, &str)]) -> Result<()>;
}

/// The test bot (#219, ADR-0012): a throwaway bot with Telegram Serverless
/// on, touched only through its CLI token. Its id is the digits of the
/// token's `app<id>`; before pasting the token anywhere, the harness checks
/// that the probe run's `getMe` says the same id.
pub struct TestBot {
    /// `app<id>:<secret>`. Never printed: `Debug` shows nothing of it.
    pub token: Zeroizing<String>,
    /// The harness's own client of the Serverless the server checks with.
    pub serverless: tg_mcp::serverless::Serverless,
}

impl std::fmt::Debug for TestBot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestBot").finish_non_exhaustive()
    }
}

/// One world a run happens in.
pub struct World {
    /// `fake` or `real`.
    pub name: &'static str,
    /// How the report names the world and its server, e.g. `real world, image …`.
    pub label: String,
    pub server: Server,
    pub driver: Arc<dyn Driver>,
    pub peer: Arc<dyn Peer>,
    /// Every Grant of the Test account must have this `whoami` id before its
    /// first write, or the run aborts.
    pub test_account: i64,
    pub peer_account: i64,
    /// The Test account's Cloud password, typed on the login page when asked.
    pub cloud_password: Option<Zeroizing<String>>,
    /// How often the Login flow polls the login page.
    pub poll_every: Duration,
    /// How long a QR login may take before the run fails.
    pub login_timeout: Duration,
    /// How a run takes and keeps the Test account's lease.
    pub lease: crate::lease::Terms,
    /// The server's logs and database, when the harness started the server.
    pub observed: Option<crate::invariants::Observed>,
    /// Restarts the server, when the harness started it (not `--target`).
    pub restart: Option<Arc<dyn Restart>>,
    /// The Test account's names (first, last, username), kept out of the database.
    pub account_names: Vec<String>,
    /// The test bot, when configured (`TG_ACCEPT_BOT_TOKEN`).
    pub bot: Option<TestBot>,
    /// Whatever must live as long as the world (e.g. the server under test).
    pub(crate) _keep: Vec<Box<dyn Any + Send + Sync>>,
}

impl World {
    /// The account `who` must be.
    pub fn account_of(&self, who: Who) -> i64 {
        match who {
            Who::TestAccount => self.test_account,
            Who::Peer => self.peer_account,
        }
    }

    pub fn party(&self, who: Who) -> &dyn Party {
        match who {
            Who::TestAccount => self.driver.as_ref(),
            Who::Peer => self.peer.as_ref(),
        }
    }

    /// The interlock on the harness's own logins: the Driver must be the Test
    /// account and the Peer the Peer, before anything is written.
    pub async fn check_parties(&self) -> Result<()> {
        let driver = self.driver.account_id().await?;
        if driver != self.test_account {
            bail!(
                "interlock: the Driver is logged into account {driver}, not the Test account {}; nothing was written",
                self.test_account
            );
        }
        let peer = self.peer.account_id().await?;
        if peer != self.peer_account {
            bail!(
                "interlock: the Peer is logged into account {peer}, not the configured Peer {}; nothing was written",
                self.peer_account
            );
        }
        if peer == driver {
            bail!("interlock: the Peer and the Test account are the same account {peer}");
        }
        Ok(())
    }
}

/// The token of a `tg://login?token=…` URL, as Telegram's apps read it.
pub fn login_token(qr_url: &str) -> Result<String> {
    // The URL carries a login token: errors never quote it.
    let url = url::Url::parse(qr_url).context("the QR login is not a URL")?;
    ensure!(
        url.scheme() == "tg" && url.host_str() == Some("login"),
        "not a tg://login URL"
    );
    url.query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned())
        .filter(|t| !t.is_empty())
        .context("tg://login URL without a token")
}

/// A chat id as the server issues it (`user:N~hash`), parsed.
pub fn chat_ref(chat: &str) -> Result<ChatRef> {
    use std::str::FromStr;
    ChatRef::from_str(chat).map_err(|e| anyhow::anyhow!("{chat}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_token_of_a_login_url() {
        assert_eq!(login_token("tg://login?token=AbC-_9").unwrap(), "AbC-_9");
        assert!(login_token("tg://resolve?domain=x").is_err());
        assert!(login_token("tg://login?token=").is_err());
        let err = login_token("nonsense secret-token").unwrap_err();
        assert!(!format!("{err:#}").contains("secret-token"), "{err:#}");
    }
}
