//! The harness's own Telegram logins (the Driver and the Peer), on the same
//! pinned grammers as the server, kept in the server's snapshot format.

use std::{
    io::{BufRead, Write},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use grammers_client::{Client, InvocationError, SenderPool, SignInError, tl};
use grammers_mtsender::ConnectionParams;
use tg_mcp::tg::session::SessionStore;
use zeroize::Zeroizing;

use crate::{
    blocked,
    config::{self, App},
    world::{
        Clip, Driver, EntityKind, OutboxRead, Party, Peer, PeerFile, PeerPlace, PublicBot,
        ReadState, SeenDraft, SeenEntity, SeenFile, SeenMessage, SeenPoll, UnreadCounts,
    },
};

/// The device the server's sessions show as in Telegram's Active sessions.
const SERVER_DEVICE: &str = "Unofficial MCP Server";

/// Which of the harness's logins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Driver,
    Peer,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Role::Driver => "Driver",
            Role::Peer => "Peer",
        }
    }

    fn session_key(self) -> &'static str {
        match self {
            Role::Driver => config::DRIVER_SESSION,
            Role::Peer => config::PEER_SESSION,
        }
    }

    fn id_key(self) -> &'static str {
        match self {
            Role::Driver => config::ACCOUNT_ID,
            Role::Peer => config::PEER_ID,
        }
    }
}

/// A logged-in Telegram client of the Test account or the Peer.
pub struct TgClient {
    pub(crate) client: Client,
    role: Role,
}

impl Drop for TgClient {
    fn drop(&mut self) {
        self.client.disconnect();
    }
}

fn connect(app: &App, store: SessionStore, role: Role) -> (Client, Arc<SessionStore>) {
    let store = Arc::new(store);
    let SenderPool { runner, handle, .. } = SenderPool::with_configuration(
        store.clone(),
        app.api_id,
        ConnectionParams {
            device_model: format!("tg-mcp acceptance {}", role.name()),
            system_version: "tg-mcp acceptance".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            ..ConnectionParams::default()
        },
    );
    tokio::spawn(runner.run());
    (Client::new(handle), store)
}

/// A Telegram error as the run sees it: blocked when Telegram limits the
/// account, else a plain failure.
pub(crate) fn telegram(err: InvocationError, what: &str) -> anyhow::Error {
    if let InvocationError::Rpc(rpc) = &err
        && let Some(b) = blocked::rpc(rpc.code, &rpc.name, rpc.value)
    {
        return anyhow::Error::new(b).context(what.to_string());
    }
    anyhow::Error::new(err).context(what.to_string())
}

impl TgClient {
    /// Connects with a stored login.
    pub fn open(app: &App, snapshot: &[u8], role: Role) -> Result<Self> {
        let store = SessionStore::from_snapshot(snapshot)
            .map_err(|e| anyhow::anyhow!("the {} login is unreadable: {e}", role.name()))?;
        let (client, _) = connect(app, store, role);
        Ok(Self { client, role })
    }

    /// The logged-in account's user id.
    pub async fn me(&self) -> Result<i64> {
        Ok(self.self_user().await?.id)
    }

    /// The account's first and last name and username, as Telegram has them.
    pub async fn names(&self) -> Result<Vec<String>> {
        let u = self.self_user().await?;
        Ok([u.first_name, u.last_name, u.username]
            .into_iter()
            .flatten()
            .filter(|n| !n.is_empty())
            .collect())
    }

    // ── The MTProto calls the harness makes, each in one place ─────────────

    /// The logged-in account itself.
    pub(crate) async fn self_user(&self) -> Result<tl::types::User> {
        let users = self
            .client
            .invoke(&tl::functions::users::GetUsers {
                id: vec![tl::enums::InputUser::UserSelf],
            })
            .await
            .map_err(|e| telegram(e, &format!("the {}'s own account", self.role.name())))?;
        match users.into_iter().next() {
            Some(tl::enums::User::User(u)) => Ok(u),
            _ => bail!(
                "Telegram didn't describe the {}'s account",
                self.role.name()
            ),
        }
    }

    /// The first 100 dialogs: plenty for accounts that hold only fixtures.
    pub(crate) async fn dialogs(&self) -> Result<Dialogs> {
        let answer = self
            .client
            .invoke(&tl::functions::messages::GetDialogs {
                exclude_pinned: false,
                folder_id: None,
                offset_date: 0,
                offset_id: 0,
                offset_peer: tl::enums::InputPeer::Empty,
                limit: 100,
                hash: 0,
            })
            .await
            .map_err(|e| telegram(e, "messages.getDialogs"))?;
        Ok(match answer {
            tl::enums::messages::Dialogs::Dialogs(d) => Dialogs {
                dialogs: d.dialogs,
                chats: d.chats,
                users: d.users,
            },
            tl::enums::messages::Dialogs::Slice(d) => Dialogs {
                dialogs: d.dialogs,
                chats: d.chats,
                users: d.users,
            },
            tl::enums::messages::Dialogs::NotModified(_) => Dialogs::default(),
        })
    }

    /// The latest `limit` messages of `peer`, newest first.
    pub(crate) async fn history(
        &self,
        peer: tl::enums::InputPeer,
        limit: i32,
    ) -> Result<Vec<tl::enums::Message>> {
        let history = self
            .client
            .invoke(&tl::functions::messages::GetHistory {
                peer,
                offset_id: 0,
                offset_date: 0,
                add_offset: 0,
                limit,
                max_id: 0,
                min_id: 0,
                hash: 0,
            })
            .await
            .map_err(|e| telegram(e, "messages.getHistory"))?;
        Ok(match history {
            tl::enums::messages::Messages::Messages(m) => m.messages,
            tl::enums::messages::Messages::Slice(m) => m.messages,
            tl::enums::messages::Messages::ChannelMessages(m) => m.messages,
            tl::enums::messages::Messages::NotModified(_) => Vec::new(),
        })
    }

    /// Sends plain `text` to `peer`, in forum Topic `topic` if given; the
    /// sent message's id, when Telegram's answer names it.
    pub(crate) async fn send_text(
        &self,
        peer: tl::enums::InputPeer,
        text: &str,
        topic: Option<i32>,
    ) -> Result<Option<i32>> {
        self.send_with_entities(peer, text, topic, Vec::new()).await
    }

    /// [`Self::send_text`] with formatting `entities` over `text`.
    pub(crate) async fn send_with_entities(
        &self,
        peer: tl::enums::InputPeer,
        text: &str,
        topic: Option<i32>,
        entities: Vec<tl::enums::MessageEntity>,
    ) -> Result<Option<i32>> {
        let random_id = random_id();
        let updates = self
            .client
            .invoke(&tl::functions::messages::SendMessage {
                no_webpage: true,
                silent: true,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: topic.map(|top| {
                    tl::enums::InputReplyTo::Message(tl::types::InputReplyToMessage {
                        reply_to_msg_id: top,
                        top_msg_id: Some(top),
                        reply_to_peer_id: None,
                        quote_text: None,
                        quote_entities: None,
                        quote_offset: None,
                        monoforum_peer_id: None,
                        todo_item_id: None,
                        poll_option: None,
                    })
                }),
                message: text.to_string(),
                random_id,
                reply_markup: None,
                entities: (!entities.is_empty()).then_some(entities),
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
                rich_message: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.sendMessage"))?;
        Ok(sent_id(&updates, random_id))
    }

    /// Messages `ids` of `peer`, as Telegram holds them.
    pub(crate) async fn messages(
        &self,
        peer: tl::enums::InputPeer,
        ids: &[i32],
    ) -> Result<Vec<tl::types::Message>> {
        let id: Vec<_> = ids
            .iter()
            .map(|&id| tl::enums::InputMessage::Id(tl::types::InputMessageId { id }))
            .collect();
        let answer = match input_channel(&peer) {
            Some(channel) => self
                .client
                .invoke(&tl::functions::channels::GetMessages { channel, id })
                .await
                .map_err(|e| telegram(e, "channels.getMessages"))?,
            None => self
                .client
                .invoke(&tl::functions::messages::GetMessages { id })
                .await
                .map_err(|e| telegram(e, "messages.getMessages"))?,
        };
        let messages = match answer {
            tl::enums::messages::Messages::Messages(m) => m.messages,
            tl::enums::messages::Messages::Slice(m) => m.messages,
            tl::enums::messages::Messages::ChannelMessages(m) => m.messages,
            tl::enums::messages::Messages::NotModified(_) => Vec::new(),
        };
        Ok(messages
            .into_iter()
            .filter_map(|m| match m {
                tl::enums::Message::Message(m) => Some(m),
                _ => None,
            })
            .collect())
    }

    /// `peer`'s dialog.
    pub(crate) async fn dialog(&self, peer: tl::enums::InputPeer) -> Result<tl::types::Dialog> {
        let tl::enums::messages::PeerDialogs::Dialogs(found) = self
            .client
            .invoke(&tl::functions::messages::GetPeerDialogs {
                peers: vec![tl::enums::InputDialogPeer::Peer(
                    tl::types::InputDialogPeer { peer },
                )],
            })
            .await
            .map_err(|e| telegram(e, "messages.getPeerDialogs"))?;
        found
            .dialogs
            .into_iter()
            .find_map(|d| match d {
                tl::enums::Dialog::Dialog(d) => Some(d),
                _ => None,
            })
            .context("Telegram returned no such dialog")
    }

    /// Deletes this account's messages `ids` in `peer`, for everyone.
    pub(crate) async fn delete(&self, peer: &tl::enums::InputPeer, ids: Vec<i32>) -> Result<()> {
        match input_channel(peer) {
            Some(channel) => {
                self.client
                    .invoke(&tl::functions::channels::DeleteMessages { channel, id: ids })
                    .await
                    .map_err(|e| telegram(e, "channels.deleteMessages"))?;
            }
            None => {
                self.client
                    .invoke(&tl::functions::messages::DeleteMessages {
                        revoke: true,
                        id: ids,
                    })
                    .await
                    .map_err(|e| telegram(e, "messages.deleteMessages"))?;
            }
        }
        Ok(())
    }

    /// The forum fixture, as this account sees it.
    async fn forum_peer(&self) -> Result<tl::enums::InputPeer> {
        self.dialogs()
            .await?
            .chats
            .into_iter()
            .find_map(|c| match c {
                tl::enums::Chat::Channel(c) if c.title == crate::fixtures::FORUM => {
                    Some(tl::enums::InputPeer::Channel(tl::types::InputPeerChannel {
                        channel_id: c.id,
                        access_hash: c.access_hash.unwrap_or(0),
                    }))
                }
                _ => None,
            })
            .context("the forum fixture is not among the dialogs: run `cargo accept fixtures`")
    }

    /// Where the Peer writes, as an input peer and a Topic (none for General).
    async fn place(
        &self,
        test_account: i64,
        place: PeerPlace,
    ) -> Result<(tl::enums::InputPeer, Option<i32>)> {
        Ok(match place {
            PeerPlace::A => (self.test_account_peer(test_account).await?, None),
            PeerPlace::Forum { topic } => (self.forum_peer().await?, (topic != 1).then_some(topic)),
            PeerPlace::G => (self.g_peer().await?, None),
        })
    }

    /// The group G, as this account sees it.
    async fn g_peer(&self) -> Result<tl::enums::InputPeer> {
        self.dialogs()
            .await?
            .chats
            .into_iter()
            .find_map(|c| match c {
                tl::enums::Chat::Chat(c) if c.title == crate::fixtures::G && !c.deactivated => {
                    Some(tl::enums::InputPeer::Chat(tl::types::InputPeerChat {
                        chat_id: c.id,
                    }))
                }
                _ => None,
            })
            .context("G is not among the dialogs: run `cargo accept fixtures`")
    }

    /// Replaces `peer`'s Draft with plain `text` (`""` clears it).
    async fn save_draft(&self, peer: tl::enums::InputPeer, text: &str) -> Result<()> {
        self.client
            .invoke(&tl::functions::messages::SaveDraft {
                no_webpage: true,
                invert_media: false,
                reply_to: None,
                peer,
                message: text.to_string(),
                entities: None,
                media: None,
                effect: None,
                suggested_post: None,
                rich_message: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.saveDraft"))?;
        Ok(())
    }

    /// The Draft of `peer`'s dialog.
    async fn dialog_draft(&self, peer: tl::enums::InputPeer) -> Result<Option<SeenDraft>> {
        Ok(self
            .dialog(peer)
            .await?
            .draft
            .and_then(|draft| seen(draft, None)))
    }

    /// A forum's Topics.
    pub(crate) async fn forum_topics(
        &self,
        peer: tl::enums::InputPeer,
    ) -> Result<Vec<tl::types::ForumTopic>> {
        let tl::enums::messages::ForumTopics::Topics(topics) = self
            .client
            .invoke(&tl::functions::messages::GetForumTopics {
                peer,
                q: None,
                offset_date: 0,
                offset_id: 0,
                offset_topic: 0,
                limit: 100,
            })
            .await
            .map_err(|e| telegram(e, "messages.getForumTopics"))?;
        Ok(topics
            .topics
            .into_iter()
            .filter_map(|t| match t {
                tl::enums::ForumTopic::Topic(t) => Some(t),
                _ => None,
            })
            .collect())
    }

    /// The server's Telegram sessions on this account created since `since`.
    async fn server_authorizations(&self, since: i64) -> Result<Vec<tl::types::Authorization>> {
        let tl::enums::account::Authorizations::Authorizations(all) = self
            .client
            .invoke(&tl::functions::account::GetAuthorizations {})
            .await
            .map_err(|e| telegram(e, "account.getAuthorizations"))?;
        Ok(all
            .authorizations
            .into_iter()
            .map(|tl::enums::Authorization::Authorization(a)| a)
            .filter(|a| {
                !a.current && a.device_model == SERVER_DEVICE && i64::from(a.date_created) >= since
            })
            .collect())
    }

    /// The Test account as the Peer addresses it: their chat (fixture A) puts
    /// its user, with the access hash, among the Peer's dialogs.
    async fn test_account_peer(&self, test_account: i64) -> Result<tl::enums::InputPeer> {
        let access_hash = self
            .dialogs()
            .await?
            .users
            .into_iter()
            .find_map(|u| match u {
                tl::enums::User::User(u) if u.id == test_account => u.access_hash,
                _ => None,
            })
            .context("the Peer has no chat with the Test account: run `cargo accept fixtures`")?;
        Ok(tl::enums::InputPeer::User(tl::types::InputPeerUser {
            user_id: test_account,
            access_hash,
        }))
    }
}

/// A page of dialogs and the chats and users they name.
#[derive(Default)]
pub(crate) struct Dialogs {
    pub dialogs: Vec<tl::enums::Dialog>,
    pub chats: Vec<tl::enums::Chat>,
    pub users: Vec<tl::enums::User>,
}

/// The id of the message sent with `random_id`, from `messages.sendMessage`'s answer.
fn sent_id(updates: &tl::enums::Updates, random_id: i64) -> Option<i32> {
    match updates {
        tl::enums::Updates::UpdateShortSentMessage(u) => Some(u.id),
        tl::enums::Updates::Updates(u) => message_id_of(&u.updates, random_id),
        tl::enums::Updates::Combined(u) => message_id_of(&u.updates, random_id),
        _ => None,
    }
}

fn message_id_of(updates: &[tl::enums::Update], random_id: i64) -> Option<i32> {
    updates.iter().find_map(|u| match u {
        tl::enums::Update::MessageId(u) if u.random_id == random_id => Some(u.id),
        _ => None,
    })
}

/// A fresh `random_id` for a message or a Topic.
pub(crate) fn random_id() -> i64 {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("the OS has randomness");
    i64::from_le_bytes(b)
}

#[async_trait]
impl Party for TgClient {
    async fn account_id(&self) -> Result<i64> {
        self.me().await
    }

    async fn accept_login(&self, qr_url: &str) -> Result<()> {
        let token = crate::world::login_token(qr_url)?;
        let token = URL_SAFE_NO_PAD
            .decode(token.trim_end_matches('='))
            .context("the QR's token is not base64url")?;
        self.client
            .invoke(&tl::functions::auth::AcceptLoginToken { token })
            .await
            .map_err(|e| telegram(e, "auth.acceptLoginToken"))?;
        Ok(())
    }
}

/// A chat id as the server issues it (`user:N~hash`), as Telegram's input peer:
/// the server and the Driver are the same account, so the hash is valid for both.
pub(crate) fn input_peer(chat: &str) -> Result<tl::enums::InputPeer> {
    use tg_mcp::tg::chats::ChatId;
    let parsed = crate::world::chat_ref(chat)?;
    let hash = parsed.access_hash().unwrap_or(0);
    Ok(match parsed.chat() {
        ChatId::User(user_id) => tl::enums::InputPeer::User(tl::types::InputPeerUser {
            user_id,
            access_hash: hash,
        }),
        ChatId::Chat(chat_id) => tl::enums::InputPeer::Chat(tl::types::InputPeerChat { chat_id }),
        ChatId::Channel(channel_id) => tl::enums::InputPeer::Channel(tl::types::InputPeerChannel {
            channel_id,
            access_hash: hash,
        }),
    })
}

/// A channel's input peer as the input channel channel methods take.
pub(crate) fn input_channel(peer: &tl::enums::InputPeer) -> Option<tl::enums::InputChannel> {
    match peer {
        tl::enums::InputPeer::Channel(c) => {
            Some(tl::enums::InputChannel::Channel(tl::types::InputChannel {
                channel_id: c.channel_id,
                access_hash: c.access_hash,
            }))
        }
        _ => None,
    }
}

/// Telegram's formatting entities as the harness compares them.
fn seen_entities(entities: Option<Vec<tl::enums::MessageEntity>>) -> Vec<SeenEntity> {
    entities
        .unwrap_or_default()
        .into_iter()
        .map(|e| {
            let (kind, offset, length, url) = match e {
                tl::enums::MessageEntity::Bold(e) => (EntityKind::Bold, e.offset, e.length, None),
                tl::enums::MessageEntity::Italic(e) => {
                    (EntityKind::Italic, e.offset, e.length, None)
                }
                tl::enums::MessageEntity::Code(e) => (EntityKind::Code, e.offset, e.length, None),
                tl::enums::MessageEntity::Pre(e) => (EntityKind::Pre, e.offset, e.length, None),
                tl::enums::MessageEntity::TextUrl(e) => {
                    (EntityKind::TextUrl, e.offset, e.length, Some(e.url))
                }
                _ => (EntityKind::Other, 0, 0, None),
            };
            SeenEntity {
                kind,
                offset: offset.max(0) as usize,
                length: length.max(0) as usize,
                url,
            }
        })
        .collect()
}

fn seen(draft: tl::enums::DraftMessage, topic: Option<i32>) -> Option<SeenDraft> {
    let tl::enums::DraftMessage::Message(m) = draft else {
        return None;
    };
    if m.message.is_empty() {
        return None;
    }
    let entities = seen_entities(m.entities);
    let reply_to = match m.reply_to {
        Some(tl::enums::InputReplyTo::Message(r)) if Some(r.reply_to_msg_id) != topic => {
            Some(r.reply_to_msg_id)
        }
        _ => None,
    };
    Some(SeenDraft {
        text: m.message,
        entities,
        reply_to,
    })
}

/// A sent message's Topic and what it replies to, from its reply header: in
/// a forum Topic the header points at the Topic (`forum_topic`), with the
/// message it answers as `reply_to_msg_id` when `reply_to_top_id` is set.
fn topic_and_reply(header: Option<&tl::enums::MessageReplyHeader>) -> (Option<i32>, Option<i32>) {
    let Some(tl::enums::MessageReplyHeader::Header(h)) = header else {
        return (None, None);
    };
    match (h.forum_topic, h.reply_to_top_id) {
        (true, Some(top)) => (Some(top), h.reply_to_msg_id),
        (true, None) => (h.reply_to_msg_id, None),
        (false, _) => (None, h.reply_to_msg_id),
    }
}

/// The emoji of the account's own reaction among `reactions`.
/// A message's file as this side sees it.
fn seen_file(media: Option<&tl::enums::MessageMedia>) -> Option<SeenFile> {
    match media? {
        tl::enums::MessageMedia::Photo(_) => Some(SeenFile {
            kind: "photo".into(),
            name: None,
            size: None,
            duration_s: None,
        }),
        tl::enums::MessageMedia::Document(d) => {
            let Some(tl::enums::Document::Document(doc)) = &d.document else {
                return None;
            };
            let mut name = None;
            let mut duration_s = None;
            for attribute in &doc.attributes {
                match attribute {
                    tl::enums::DocumentAttribute::Filename(f) => name = Some(f.file_name.clone()),
                    tl::enums::DocumentAttribute::Audio(a) => {
                        duration_s = u32::try_from(a.duration).ok();
                    }
                    _ => {}
                }
            }
            Some(SeenFile {
                kind: if d.voice { "voice" } else { "document" }.into(),
                name,
                size: u64::try_from(doc.size).ok(),
                duration_s,
            })
        }
        _ => None,
    }
}

/// A message's poll as this side sees it, with its options' bytes.
fn seen_poll(media: Option<&tl::enums::MessageMedia>) -> Option<(SeenPoll, Vec<Vec<u8>>)> {
    let Some(tl::enums::MessageMedia::Poll(media)) = media else {
        return None;
    };
    let tl::enums::Poll::Poll(poll) = &media.poll;
    let tl::enums::TextWithEntities::Entities(question) = &poll.question;
    let answers: Vec<(String, Vec<u8>)> = poll
        .answers
        .iter()
        .filter_map(|a| match a {
            tl::enums::PollAnswer::Answer(a) => {
                let tl::enums::TextWithEntities::Entities(text) = &a.text;
                Some((text.text.clone(), a.option.clone()))
            }
            tl::enums::PollAnswer::InputPollAnswer(_) => None,
        })
        .collect();
    let tl::enums::PollResults::Results(results) = &media.results;
    let chosen: Vec<Vec<u8>> = results
        .results
        .iter()
        .flatten()
        .map(|tl::enums::PollAnswerVoters::Voters(v)| v)
        .filter(|v| v.chosen)
        .map(|v| v.option.clone())
        .collect();
    let seen = SeenPoll {
        question: question.text.clone(),
        options: answers.iter().map(|(text, _)| text.clone()).collect(),
        multiple: poll.multiple_choice,
        anonymous: !poll.public_voters,
        quiz: poll.quiz,
        chosen: answers
            .iter()
            .enumerate()
            .filter(|(_, (_, option))| chosen.contains(option))
            .map(|(i, _)| i)
            .collect(),
    };
    Some((
        seen,
        answers.into_iter().map(|(_, option)| option).collect(),
    ))
}

fn chosen_reaction(reactions: Option<&tl::enums::MessageReactions>) -> Option<String> {
    let tl::enums::MessageReactions::Reactions(r) = reactions?;
    r.results.iter().find_map(|c| {
        let tl::enums::ReactionCount::Count(c) = c;
        match (&c.reaction, c.chosen_order) {
            (tl::enums::Reaction::Emoji(e), Some(_)) => Some(e.emoticon.clone()),
            (_, Some(_)) => Some("(not an emoji)".into()),
            _ => None,
        }
    })
}

#[async_trait]
impl Driver for TgClient {
    async fn saved_draft(&self) -> Result<Option<String>> {
        Ok(self
            .dialog_draft(tl::enums::InputPeer::PeerSelf)
            .await?
            .map(|d| d.text))
    }

    async fn set_saved_draft(&self, text: &str) -> Result<()> {
        self.save_draft(tl::enums::InputPeer::PeerSelf, text).await
    }

    async fn draft(&self, chat: &str, topic: Option<i32>) -> Result<Option<SeenDraft>> {
        let peer = input_peer(chat)?;
        let Some(topic) = topic else {
            return self.dialog_draft(peer).await;
        };
        let draft = self
            .forum_topics(peer.clone())
            .await?
            .into_iter()
            .find(|t| t.id == topic)
            .map(|t| t.draft);
        match draft {
            Some(Some(d)) => Ok(seen(d, Some(topic))),
            // General's Draft may be the chat's own.
            _ if topic == 1 => self.dialog_draft(peer).await,
            _ => Ok(None),
        }
    }

    async fn save_to_saved(&self, chat: &str, text: &str) -> Result<Option<i32>> {
        let from_peer = input_peer(chat)?;
        let id = self
            .history(from_peer.clone(), 30)
            .await?
            .iter()
            .find_map(|m| match m {
                tl::enums::Message::Message(m) if m.message == text => Some(m.id),
                _ => None,
            })
            .with_context(|| format!("no message reading {text:?} in {chat}"))?;
        let random_id = random_id();
        let updates = self
            .client
            .invoke(&tl::functions::messages::ForwardMessages {
                silent: true,
                background: false,
                with_my_score: false,
                drop_author: false,
                drop_media_captions: false,
                noforwards: false,
                allow_paid_floodskip: false,
                from_ephemeral: false,
                from_peer,
                id: vec![id],
                random_id: vec![random_id],
                to_peer: tl::enums::InputPeer::PeerSelf,
                top_msg_id: None,
                reply_to: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                video_timestamp: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.forwardMessages"))?;
        if let Some(id) = sent_id(&updates, random_id) {
            return Ok(Some(id));
        }
        // The answer named no id: find the copy, so the run can delete it.
        let copy = self
            .history(tl::enums::InputPeer::PeerSelf, 10)
            .await?
            .iter()
            .find_map(|m| match m {
                tl::enums::Message::Message(m) if m.message == text => Some(m.id),
                _ => None,
            })
            .context("the forward to Saved Messages left no copy there")?;
        Ok(Some(copy))
    }

    async fn saved_peer_of(&self, id: i32) -> Result<Option<i64>> {
        let found = self.messages(tl::enums::InputPeer::PeerSelf, &[id]).await?;
        Ok(found
            .into_iter()
            .find(|m| m.id == id)
            .and_then(|m| match m.saved_peer_id {
                Some(tl::enums::Peer::User(u)) => Some(u.user_id),
                Some(tl::enums::Peer::Chat(c)) => Some(c.chat_id),
                Some(tl::enums::Peer::Channel(c)) => Some(c.channel_id),
                None => None,
            }))
    }

    async fn public_bot(&self, username: &str) -> Result<PublicBot> {
        let bot = crate::fixtures::resolve_user(self, username).await?;
        anyhow::ensure!(bot.bot, "@{username} is no bot");
        let tl::enums::users::UserFull::Full(full) = self
            .client
            .invoke(&tl::functions::users::GetFullUser {
                id: tl::enums::InputUser::User(tl::types::InputUser {
                    user_id: bot.id,
                    access_hash: bot.access_hash.unwrap_or(0),
                }),
            })
            .await
            .map_err(|e| telegram(e, "users.getFullUser"))?;
        let tl::enums::UserFull::Full(user) = full.full_user;
        let commands = user
            .bot_info
            .and_then(|tl::enums::BotInfo::Info(info)| info.commands)
            .unwrap_or_default()
            .into_iter()
            .map(|tl::enums::BotCommand::Command(c)| c.command)
            .collect();
        Ok(PublicBot {
            chat_id: tg_mcp::tg::chats::ChatRef::new(
                tg_mcp::tg::chats::ChatId::User(bot.id),
                bot.access_hash,
            )
            .to_string(),
            commands: Some(commands),
        })
    }

    async fn joined(&self, chat: &str, user: i64) -> Result<Option<i64>> {
        let peer = input_peer(chat)?;
        if let Some(channel) = input_channel(&peer) {
            let them = self
                .dialogs()
                .await?
                .users
                .into_iter()
                .find_map(|u| match u {
                    tl::enums::User::User(u) if u.id == user => u.access_hash,
                    _ => None,
                })
                .context("the user is not among the Test account's dialogs")?;
            let tl::enums::channels::ChannelParticipant::Participant(p) = self
                .client
                .invoke(&tl::functions::channels::GetParticipant {
                    channel,
                    participant: tl::enums::InputPeer::User(tl::types::InputPeerUser {
                        user_id: user,
                        access_hash: them,
                    }),
                })
                .await
                .map_err(|e| telegram(e, "channels.getParticipant"))?;
            use tl::enums::ChannelParticipant as P;
            return Ok(match p.participant {
                P::Participant(p) => Some(p.date),
                P::ParticipantSelf(p) => Some(p.date),
                P::Admin(p) => Some(p.date),
                _ => None,
            }
            .map(i64::from));
        }
        let tl::enums::InputPeer::Chat(c) = peer else {
            bail!("{chat} is no group");
        };
        let tl::enums::messages::ChatFull::Full(full) = self
            .client
            .invoke(&tl::functions::messages::GetFullChat { chat_id: c.chat_id })
            .await
            .map_err(|e| telegram(e, "messages.getFullChat"))?;
        let tl::enums::ChatFull::Full(f) = full.full_chat else {
            bail!("{chat} is no basic group");
        };
        let tl::enums::ChatParticipants::Participants(ps) = f.participants else {
            return Ok(None);
        };
        use tl::enums::ChatParticipant as P;
        Ok(ps
            .participants
            .into_iter()
            .find_map(|p| match p {
                P::Participant(p) if p.user_id == user => Some(p.date),
                P::Admin(p) if p.user_id == user => Some(p.date),
                _ => None,
            })
            .map(i64::from))
    }

    async fn type_draft(&self, chat: &str, text: &str) -> Result<()> {
        self.save_draft(input_peer(chat)?, text).await
    }

    async fn unread_counts(&self, chat: &str) -> Result<Option<UnreadCounts>> {
        let d = self.dialog(input_peer(chat)?).await?;
        let n = |count: i32| u64::try_from(count).unwrap_or(0);
        Ok(Some(UnreadCounts {
            mentions: n(d.unread_mentions_count),
            reactions: n(d.unread_reactions_count),
        }))
    }

    async fn see_unread(&self, chat: &str) -> Result<bool> {
        let peer = input_peer(chat)?;
        self.client
            .invoke(&tl::functions::messages::ReadMentions {
                peer: peer.clone(),
                top_msg_id: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.readMentions"))?;
        self.client
            .invoke(&tl::functions::messages::ReadReactions {
                peer,
                top_msg_id: None,
                saved_peer_id: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.readReactions"))?;
        Ok(true)
    }

    async fn ask_bot(
        &self,
        username: &str,
        text: &str,
        expect: &str,
        wait: std::time::Duration,
    ) -> Result<Option<bool>> {
        let bot = crate::fixtures::resolve_user(self, username).await?;
        anyhow::ensure!(bot.bot, "@{username} is no bot");
        let chat = tg_mcp::tg::chats::ChatRef::new(
            tg_mcp::tg::chats::ChatId::User(bot.id),
            bot.access_hash,
        )
        .to_string();
        self.send_text(input_peer(&chat)?, text, None).await?;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let replied = self.history(input_peer(&chat)?, 10).await?.iter().any(|m| {
                matches!(m, tl::enums::Message::Message(m) if !m.out && m.message.contains(expect))
            });
            if replied {
                return Ok(Some(true));
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(Some(false));
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    }

    async fn say(&self, chat: &str, text: &str) -> Result<Option<i32>> {
        let id = self.send_text(input_peer(chat)?, text, None).await?;
        id.context("Telegram's answer to the Test account's message names no message id")
            .map(Some)
    }

    async fn delete_message(&self, chat: &str, id: i64) -> Result<()> {
        let id = i32::try_from(id).context("a message id out of range")?;
        self.delete(&input_peer(chat)?, vec![id]).await
    }

    async fn message(&self, chat: &str, id: i64) -> Result<Option<SeenMessage>> {
        let id = i32::try_from(id).context("a message id out of range")?;
        let found = self.messages(input_peer(chat)?, &[id]).await?;
        Ok(found.into_iter().find(|m| m.id == id).map(|m| {
            let (topic, reply_to) = topic_and_reply(m.reply_to.as_ref());
            SeenMessage {
                text: m.message,
                entities: seen_entities(m.entities),
                topic,
                reply_to,
            }
        }))
    }

    async fn poll(&self, chat: &str, id: i64) -> Result<Option<SeenPoll>> {
        let id = i32::try_from(id).context("a message id out of range")?;
        let found = self.messages(input_peer(chat)?, &[id]).await?;
        Ok(found
            .into_iter()
            .find(|m| m.id == id)
            .and_then(|m| seen_poll(m.media.as_ref()))
            .map(|(poll, _)| poll))
    }

    async fn my_reaction(&self, chat: &str, id: i64) -> Result<Option<String>> {
        let id = i32::try_from(id).context("a message id out of range")?;
        let found = self.messages(input_peer(chat)?, &[id]).await?;
        Ok(found
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| chosen_reaction(m.reactions.as_ref())))
    }

    async fn pinned(&self, chat: &str, id: i64) -> Result<Option<bool>> {
        let id = i32::try_from(id).context("a message id out of range")?;
        let found = self.messages(input_peer(chat)?, &[id]).await?;
        Ok(Some(found.iter().any(|m| m.id == id && m.pinned)))
    }

    async fn pin_notice(&self, chat: &str, id: i64) -> Result<Option<i32>> {
        let id = i32::try_from(id).context("a message id out of range")?;
        Ok(self
            .history(input_peer(chat)?, 10)
            .await?
            .into_iter()
            .find_map(|m| match m {
                tl::enums::Message::Service(m)
                    if matches!(m.action, tl::enums::MessageAction::PinMessage)
                        && matches!(
                            &m.reply_to,
                            Some(tl::enums::MessageReplyHeader::Header(h))
                                if h.reply_to_msg_id == Some(id)
                        ) =>
                {
                    Some(m.id)
                }
                _ => None,
            }))
    }

    async fn read_state(&self, chat: &str, topic: Option<i32>) -> Result<ReadState> {
        let peer = input_peer(chat)?;
        let Some(topic) = topic else {
            let d = self.dialog(peer).await?;
            return Ok(ReadState {
                up_to: d.read_inbox_max_id,
                unread: Some(d.unread_count),
            });
        };
        let found = self
            .forum_topics(peer.clone())
            .await?
            .into_iter()
            .find(|t| t.id == topic);
        match found {
            Some(t) => Ok(ReadState {
                up_to: t.read_inbox_max_id,
                unread: Some(t.unread_count),
            }),
            // General may not be listed among the Topics: it is the chat's own.
            None if topic == 1 => {
                let d = self.dialog(peer).await?;
                Ok(ReadState {
                    up_to: d.read_inbox_max_id,
                    unread: None,
                })
            }
            None => bail!("the forum has no Topic {topic}"),
        }
    }

    async fn go_online(&self) -> Result<bool> {
        self.client
            .invoke(&tl::functions::account::UpdateStatus { offline: false })
            .await
            .map_err(|e| telegram(e, "account.updateStatus"))?;
        Ok(true)
    }

    async fn allow_reactions(&self, chat: &str, only: Option<&str>) -> Result<bool> {
        let available_reactions = match only {
            Some(emoji) => tl::enums::ChatReactions::Some(tl::types::ChatReactionsSome {
                reactions: vec![tl::enums::Reaction::Emoji(tl::types::ReactionEmoji {
                    emoticon: emoji.into(),
                })],
            }),
            None => tl::enums::ChatReactions::None,
        };
        self.client
            .invoke(&tl::functions::messages::SetChatAvailableReactions {
                peer: input_peer(chat)?,
                available_reactions,
                reactions_limit: None,
                paid_enabled: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.setChatAvailableReactions"))?;
        Ok(true)
    }

    async fn server_sessions_since(&self, since: i64) -> Result<usize> {
        Ok(self.server_authorizations(since).await?.len())
    }

    async fn end_server_sessions(&self, since: i64) -> Result<usize> {
        let mut ended = 0;
        for a in self.server_authorizations(since).await? {
            match self
                .client
                .invoke(&tl::functions::account::ResetAuthorization { hash: a.hash })
                .await
            {
                Ok(_) => ended += 1,
                Err(e) if e.is("FRESH_RESET_AUTHORISATION_FORBIDDEN") => bail!(
                    "Telegram doesn't let a login younger than 24 hours end other sessions; \
                     the run's Grants were revoked through /revoke anyway"
                ),
                Err(e) => return Err(telegram(e, "account.resetAuthorization")),
            }
        }
        Ok(ended)
    }
}

#[async_trait]
impl Peer for TgClient {
    async fn say_to_test_account(&self, test_account: i64, text: &str) -> Result<()> {
        self.post(test_account, PeerPlace::A, text)
            .await
            .map(|_| ())
    }

    async fn post(&self, test_account: i64, place: PeerPlace, text: &str) -> Result<Option<i32>> {
        let (peer, topic) = self.place(test_account, place).await?;
        let id = self.send_text(peer, text, topic).await?;
        id.context("Telegram's answer to the Peer's message names no message id")
            .map(Some)
    }

    async fn mention(
        &self,
        test_account: i64,
        place: PeerPlace,
        text: &str,
    ) -> Result<Option<i32>> {
        let tl::enums::InputPeer::User(user) = self.test_account_peer(test_account).await? else {
            bail!("the Test account is not a user peer");
        };
        let (peer, topic) = self.place(test_account, place).await?;
        let entity = tl::enums::MessageEntity::InputMessageEntityMentionName(
            tl::types::InputMessageEntityMentionName {
                offset: 0,
                length: text.encode_utf16().count() as i32,
                user_id: tl::enums::InputUser::User(tl::types::InputUser {
                    user_id: user.user_id,
                    access_hash: user.access_hash,
                }),
            },
        );
        let id = self
            .send_with_entities(peer, text, topic, vec![entity])
            .await?;
        id.context("Telegram's answer to the Peer's mention names no message id")
            .map(Some)
    }

    async fn read_place(&self, test_account: i64, place: PeerPlace) -> Result<bool> {
        let (peer, _) = self.place(test_account, place).await?;
        match input_channel(&peer) {
            Some(channel) => {
                self.client
                    .invoke(&tl::functions::channels::ReadHistory { channel, max_id: 0 })
                    .await
                    .map_err(|e| telegram(e, "channels.readHistory"))?;
            }
            None => {
                self.client
                    .invoke(&tl::functions::messages::ReadHistory { peer, max_id: 0 })
                    .await
                    .map_err(|e| telegram(e, "messages.readHistory"))?;
            }
        }
        Ok(true)
    }

    async fn react_to(
        &self,
        test_account: i64,
        place: PeerPlace,
        text: &str,
        emoji: &str,
    ) -> Result<bool> {
        let (peer, _) = self.place(test_account, place).await?;
        let id = self
            .history(peer.clone(), 30)
            .await?
            .iter()
            .find_map(|m| match m {
                tl::enums::Message::Message(m) if m.message == text => Some(m.id),
                _ => None,
            })
            .with_context(|| format!("the Peer sees no message reading {text:?} there"))?;
        self.client
            .invoke(&tl::functions::messages::SendReaction {
                big: false,
                add_to_recent: false,
                peer,
                msg_id: id,
                reaction: Some(vec![tl::enums::Reaction::Emoji(tl::types::ReactionEmoji {
                    emoticon: emoji.into(),
                })]),
            })
            .await
            .map_err(|e| telegram(e, "messages.sendReaction"))?;
        Ok(true)
    }

    async fn send_file(&self, test_account: i64, file: &PeerFile) -> Result<Option<i32>> {
        self.send_file_to(test_account, PeerPlace::A, file).await
    }

    async fn send_file_to(
        &self,
        test_account: i64,
        place: PeerPlace,
        file: &PeerFile,
    ) -> Result<Option<i32>> {
        let (peer, _) = self.place(test_account, place).await?;
        let mut stream = std::io::Cursor::new(file.bytes.as_slice());
        let uploaded = self
            .client
            .upload_stream(&mut stream, file.bytes.len(), file.name.to_string())
            .await
            .with_context(|| format!("uploading {}", file.name))?;
        let media = if file.photo {
            tl::enums::InputMedia::UploadedPhoto(tl::types::InputMediaUploadedPhoto {
                spoiler: false,
                live_photo: false,
                file: uploaded.raw,
                stickers: None,
                ttl_seconds: None,
                video: None,
            })
        } else {
            tl::enums::InputMedia::UploadedDocument(tl::types::InputMediaUploadedDocument {
                nosound_video: false,
                force_file: true,
                spoiler: false,
                file: uploaded.raw,
                thumb: None,
                mime_type: file.mime_type.to_string(),
                attributes: vec![tl::enums::DocumentAttribute::Filename(
                    tl::types::DocumentAttributeFilename {
                        file_name: file.name.to_string(),
                    },
                )],
                stickers: None,
                video_cover: None,
                video_timestamp: None,
                ttl_seconds: None,
            })
        };
        let random_id = random_id();
        let updates = self
            .client
            .invoke(&tl::functions::messages::SendMedia {
                silent: true,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: None,
                media,
                message: String::new(),
                random_id,
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.sendMedia"))?;
        sent_id(&updates, random_id)
            .context("Telegram's answer to the Peer's file names no message id")
            .map(Some)
    }

    /// Each photo uploaded (`messages.uploadMedia`, as `sendMultiMedia`
    /// takes only media Telegram already has), then one
    /// `messages.sendMultiMedia`.
    async fn send_album(
        &self,
        test_account: i64,
        place: PeerPlace,
        photos: &[PeerFile],
        caption_at: usize,
        caption: &str,
    ) -> Result<Option<Vec<i32>>> {
        let (peer, topic) = self.place(test_account, place).await?;
        let mut multi_media = Vec::with_capacity(photos.len());
        for (i, photo) in photos.iter().enumerate() {
            let mut stream = std::io::Cursor::new(photo.bytes.as_slice());
            let uploaded = self
                .client
                .upload_stream(&mut stream, photo.bytes.len(), photo.name.to_string())
                .await
                .with_context(|| format!("uploading {}", photo.name))?;
            let media = self
                .client
                .invoke(&tl::functions::messages::UploadMedia {
                    business_connection_id: None,
                    peer: peer.clone(),
                    media: tl::types::InputMediaUploadedPhoto {
                        spoiler: false,
                        live_photo: false,
                        file: uploaded.raw,
                        stickers: None,
                        ttl_seconds: None,
                        video: None,
                    }
                    .into(),
                })
                .await
                .map_err(|e| telegram(e, "messages.uploadMedia"))?;
            let tl::enums::MessageMedia::Photo(tl::types::MessageMediaPhoto {
                photo: Some(tl::enums::Photo::Photo(photo_held)),
                ..
            }) = media
            else {
                bail!("Telegram kept {} as no photo", photo.name);
            };
            multi_media.push(tl::enums::InputSingleMedia::Media(
                tl::types::InputSingleMedia {
                    media: tl::types::InputMediaPhoto {
                        spoiler: false,
                        live_photo: false,
                        id: tl::types::InputPhoto {
                            id: photo_held.id,
                            access_hash: photo_held.access_hash,
                            file_reference: photo_held.file_reference,
                        }
                        .into(),
                        ttl_seconds: None,
                        video: None,
                    }
                    .into(),
                    random_id: random_id(),
                    message: if i == caption_at {
                        caption.to_string()
                    } else {
                        String::new()
                    },
                    entities: None,
                },
            ));
        }
        let random_ids: Vec<i64> = multi_media
            .iter()
            .map(|tl::enums::InputSingleMedia::Media(m)| m.random_id)
            .collect();
        let updates = self
            .client
            .invoke(&tl::functions::messages::SendMultiMedia {
                silent: true,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: topic.map(|top| {
                    tl::types::InputReplyToMessage {
                        reply_to_msg_id: top,
                        top_msg_id: Some(top),
                        reply_to_peer_id: None,
                        quote_text: None,
                        quote_entities: None,
                        quote_offset: None,
                        monoforum_peer_id: None,
                        todo_item_id: None,
                        poll_option: None,
                    }
                    .into()
                }),
                multi_media,
                schedule_date: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.sendMultiMedia"))?;
        random_ids
            .iter()
            .map(|&r| sent_id(&updates, r))
            .collect::<Option<Vec<i32>>>()
            .context("Telegram's answer to the Peer's album names no id for every part")
            .map(Some)
    }

    async fn post_clip(&self, test_account: i64, clip: Clip) -> Result<Option<i32>> {
        let peer = self.test_account_peer(test_account).await?;
        let bytes = clip.bytes();
        let uploaded = self
            .client
            .upload_stream(
                &mut std::io::Cursor::new(bytes.to_vec()),
                bytes.len(),
                clip.file_name().into(),
            )
            .await
            .context("uploading the Peer's clip")?;
        let (mime_type, attribute) = match clip {
            Clip::Voice => (
                "audio/ogg",
                tl::types::DocumentAttributeAudio {
                    voice: true,
                    duration: Clip::DURATION_S,
                    title: None,
                    performer: None,
                    waveform: None,
                }
                .into(),
            ),
            Clip::Round => (
                "video/mp4",
                tl::types::DocumentAttributeVideo {
                    round_message: true,
                    supports_streaming: true,
                    nosound: false,
                    duration: f64::from(Clip::DURATION_S),
                    w: 240,
                    h: 240,
                    preload_prefix_size: None,
                    video_start_ts: None,
                    video_codec: None,
                }
                .into(),
            ),
        };
        let random_id = random_id();
        let updates = self
            .client
            .invoke(&tl::functions::messages::SendMedia {
                silent: true,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: None,
                media: tl::types::InputMediaUploadedDocument {
                    nosound_video: false,
                    force_file: false,
                    spoiler: false,
                    file: uploaded.raw,
                    thumb: None,
                    mime_type: mime_type.into(),
                    attributes: vec![attribute],
                    stickers: None,
                    video_cover: None,
                    video_timestamp: None,
                    ttl_seconds: None,
                }
                .into(),
                message: String::new(),
                random_id,
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.sendMedia"))?;
        sent_id(&updates, random_id)
            .context("Telegram's answer to the Peer's clip names no message id")
            .map(Some)
    }

    async fn find_poll(
        &self,
        test_account: i64,
        place: PeerPlace,
        question: &str,
    ) -> Result<Option<(i32, SeenPoll)>> {
        let (peer, _) = self.place(test_account, place).await?;
        Ok(self
            .history(peer, 20)
            .await?
            .into_iter()
            .find_map(|m| match m {
                tl::enums::Message::Message(m) => seen_poll(m.media.as_ref())
                    .filter(|(poll, _)| poll.question == question)
                    .map(|(poll, _)| (m.id, poll)),
                _ => None,
            }))
    }

    async fn file_from_test_account(
        &self,
        test_account: i64,
        place: PeerPlace,
        caption: &str,
    ) -> Result<Option<SeenFile>> {
        let (peer, _) = self.place(test_account, place).await?;
        Ok(self
            .history(peer, 30)
            .await?
            .into_iter()
            .find_map(|m| match m {
                tl::enums::Message::Message(m) if !m.out && m.message == caption => {
                    seen_file(m.media.as_ref())
                }
                _ => None,
            }))
    }

    async fn vote_in(
        &self,
        test_account: i64,
        place: PeerPlace,
        id: i32,
        option: usize,
    ) -> Result<()> {
        let (peer, _) = self.place(test_account, place).await?;
        let (_, options) = self
            .messages(peer.clone(), &[id])
            .await?
            .into_iter()
            .find(|m| m.id == id)
            .and_then(|m| seen_poll(m.media.as_ref()))
            .with_context(|| format!("the Peer's message {id} is no poll"))?;
        let chosen = options
            .get(option)
            .cloned()
            .with_context(|| format!("the poll has no option {option}"))?;
        self.client
            .invoke(&tl::functions::messages::SendVote {
                peer,
                msg_id: id,
                options: vec![chosen],
            })
            .await
            .map_err(|e| telegram(e, "messages.sendVote"))?;
        Ok(())
    }

    async fn post_quiz(
        &self,
        test_account: i64,
        place: PeerPlace,
        question: &str,
    ) -> Result<Option<i32>> {
        let (peer, _) = self.place(test_account, place).await?;
        let text = |text: &str| {
            tl::enums::TextWithEntities::Entities(tl::types::TextWithEntities {
                text: text.to_string(),
                entities: Vec::new(),
            })
        };
        let answer = |t: &str| {
            tl::enums::PollAnswer::InputPollAnswer(tl::types::InputPollAnswer {
                text: text(t),
                media: None,
            })
        };
        let random_id = random_id();
        let updates = self
            .client
            .invoke(&tl::functions::messages::SendMedia {
                silent: true,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer,
                reply_to: None,
                media: tl::enums::InputMedia::Poll(Box::new(tl::types::InputMediaPoll {
                    poll: tl::enums::Poll::Poll(tl::types::Poll {
                        id: 0,
                        closed: false,
                        public_voters: false,
                        multiple_choice: false,
                        quiz: true,
                        open_answers: false,
                        revoting_disabled: false,
                        shuffle_answers: false,
                        hide_results_until_close: false,
                        creator: false,
                        subscribers_only: false,
                        question: text(question),
                        answers: vec![answer("Right"), answer("Wrong")],
                        close_period: None,
                        close_date: None,
                        countries_iso2: None,
                        hash: 0,
                    }),
                    correct_answers: Some(vec![0]),
                    attached_media: None,
                    solution: None,
                    solution_entities: None,
                    solution_media: None,
                })),
                message: String::new(),
                random_id,
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            })
            .await
            .map_err(|e| telegram(e, "messages.sendMedia"))?;
        sent_id(&updates, random_id)
            .context("Telegram's answer to the Peer's quiz names no message id")
            .map(Some)
    }

    async fn delete_posts(&self, test_account: i64, place: PeerPlace, ids: &[i32]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let (peer, _) = self.place(test_account, place).await?;
        self.delete(&peer, ids.to_vec()).await
    }

    async fn read_by_test_account(&self, test_account: i64) -> Result<Option<OutboxRead>> {
        let peer = self.test_account_peer(test_account).await?;
        let read_up_to = self.dialog(peer.clone()).await?.read_outbox_max_id;
        let newest = self
            .history(peer.clone(), 20)
            .await?
            .iter()
            .find_map(|m| match m {
                tl::enums::Message::Message(m) if m.out => Some(m.id),
                _ => None,
            })
            .unwrap_or(0);
        let newest_read_date = match self
            .client
            .invoke(&tl::functions::messages::GetOutboxReadDate {
                peer,
                msg_id: newest,
            })
            .await
        {
            Ok(_) => "read".to_string(),
            Err(InvocationError::Rpc(rpc)) => rpc.name,
            Err(e) => format!("{e}"),
        };
        Ok(Some(OutboxRead {
            read_up_to,
            newest,
            newest_read_date,
        }))
    }

    async fn received_from_test_account(&self, test_account: i64, text: &str) -> Result<bool> {
        let peer = self.test_account_peer(test_account).await?;
        Ok(self.history(peer, 20).await?.iter().any(|m| match m {
            tl::enums::Message::Message(m) => !m.out && m.message == text,
            _ => false,
        }))
    }

    async fn edited_from_test_account(
        &self,
        test_account: i64,
        text: &str,
    ) -> Result<Option<bool>> {
        let peer = self.test_account_peer(test_account).await?;
        Ok(self.history(peer, 20).await?.iter().find_map(|m| match m {
            tl::enums::Message::Message(m) if !m.out && m.message == text => {
                Some(m.edit_date.is_some())
            }
            _ => None,
        }))
    }
}

/// `cargo accept sign-in driver|peer`: the first login of the Test account
/// (Driver) or the Peer, by the code Telegram sends, typed by a person. Stores
/// the login and the account id in the local file.
pub async fn sign_in(role: Role) -> Result<()> {
    let app = App::load()?;
    let (client, store) = connect(&app, SessionStore::new(), role);
    let phone = prompt(&format!(
        "Phone number of the {} account (international format): ",
        match role {
            Role::Driver => "Test",
            Role::Peer => "Peer",
        }
    ))?;
    let token = client
        .request_login_code(phone.trim(), &app.api_hash)
        .await
        .map_err(|e| telegram(e, "auth.sendCode"))?;
    let code = prompt("The code Telegram sent: ")?;
    let user = match client.sign_in(&token, code.trim()).await {
        Ok(user) => user,
        Err(SignInError::PasswordRequired(password_token)) => {
            let password = match config::get(config::CLOUD_PASSWORD)? {
                Some(p) if role == Role::Driver => p,
                _ => Zeroizing::new(prompt_hidden("Cloud password (not shown): ")?),
            };
            client
                .check_password(password_token, password.as_bytes())
                .await
                .map_err(|e| anyhow::anyhow!("the Cloud password was refused: {e}"))?
        }
        Err(SignInError::InvalidCode) => bail!("Telegram refused the code"),
        Err(e) => bail!("signing in failed: {e}"),
    };
    let id = user.raw.id();
    if let Some(configured) = config::get(role.id_key())?
        && configured.as_str() != id.to_string()
    {
        client.disconnect();
        bail!(
            "that phone logged in as account {id}, but {} is {}: nothing was saved. \
             To use another account, remove {} and {} from {} first.",
            role.id_key(),
            configured.as_str(),
            role.id_key(),
            role.session_key(),
            config::file_path()?.display()
        );
    }
    let snapshot = store
        .snapshot()
        .map_err(|e| anyhow::anyhow!("the new login can't be saved: {e}"))?;
    let encoded = Zeroizing::new(STANDARD.encode(snapshot.as_slice()));
    config::set_in_file(role.session_key(), &encoded)?;
    let path = config::set_in_file(role.id_key(), &id.to_string())?;
    client.disconnect();
    println!(
        "The {} is logged in as account {id}; its login is in {} (mode 600).",
        role.name(),
        path.display()
    );
    Ok(())
}

fn prompt(question: &str) -> Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Reads a line with the terminal's echo off (where `stty` exists).
fn prompt_hidden(question: &str) -> Result<String> {
    let stty = |arg: &str| {
        std::process::Command::new("stty")
            .arg(arg)
            .stdin(std::process::Stdio::inherit())
            .status()
            .is_ok_and(|s| s.success())
    };
    let hidden = stty("-echo");
    let line = prompt(question);
    if hidden {
        stty("echo");
        println!();
    }
    line
}
