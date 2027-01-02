//! The Fake world: the real server, in-process, on a fake Telegram.
//!
//! The fake QR login stays `waiting` until the fake Driver accepts its token,
//! so a scenario proves the same hand-off it relies on in the Real world.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use tg_mcp::{
    Deps,
    auth::clients::ClientRegistry,
    config::Config,
    db,
    serverless::{Serverless, fake::FakeServerless},
    sessions::{TokenTtl, Vault},
    tg::{
        Account, FakeConnector, FakeLogin, FakePassword, LoggedIn, Login, LoginAttempt, LoginState,
        TgError,
        chats::{BotCommand, ChatId, ChatKind, ChatSummary, RawProfile},
        fake::FakeData,
        fake::FakeProfile,
        fake::{FakeAudience, FakeRead},
        fake::{FakeChatFolder, FakePicture, FakeTopic},
        fake::{FakeMember, FakeMembers},
        members::{MemberDetail, Role},
        messages::{Media, MediaKind, RawHistoryMessage, Reaction},
    },
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::{
    fixtures,
    invariants::{LogSource, Observed},
    world::{
        Driver, EntityKind, Party, Peer, PeerFile, PeerPlace, PublicBot, ReadState, Restart,
        SeenDraft, SeenEntity, SeenFile, SeenMessage, SeenPoll, Server, TestBot, World,
    },
};
use tg_mcp::tg::markdown::EntityKind as Markdown;
use tg_mcp::tg::send_media::SendKind;

/// The fake Test account's id.
pub const TEST_ACCOUNT: i64 = 7_000_001;
/// The fake Peer's id.
pub const PEER: i64 = 7_000_002;
/// The fake Test account's Cloud password.
pub const CLOUD_PASSWORD: &str = "correct horse battery staple";

/// The fake Test account.
pub fn test_account() -> Account {
    Account {
        id: TEST_ACCOUNT,
        first_name: "Test".into(),
        last_name: None,
        username: Some("tgmcp_test".into()),
    }
}

/// The fake Peer.
pub fn peer() -> Account {
    Account {
        id: PEER,
        first_name: "Peer".into(),
        last_name: None,
        username: Some("tgmcp_peer".into()),
    }
}

/// A running Fake world and the fake Telegram behind it.
pub struct FakeWorld {
    pub world: Arc<World>,
    /// What the fake Telegram recorded (Drafts, sends, reactions, reads).
    pub connector: FakeConnector,
}

/// How to start a Fake world.
pub struct FakeWorldBuilder {
    test_data: FakeData,
    password: Option<FakePassword>,
    driver_accepts: bool,
    driver_claims: i64,
    misses_bold: bool,
    /// The test bot's token names another app id than its bot's (the guard).
    bot_mismatch: bool,
}

/// The fake fixtures' chat ids.
pub const FAKE_B: ChatId = ChatId::Chat(9001);
pub const FAKE_FORUM: ChatId = ChatId::Channel(9002);
pub const FAKE_RELEASES: i32 = 10;
pub const FAKE_G: ChatId = ChatId::Chat(9003);
pub const FAKE_WORK: i32 = 2;
/// The Test account's messages whose audience the fake knows: in A, and in G.
pub const FAKE_AUDIENCE_A: i32 = 6;
pub const FAKE_AUDIENCE_G: i32 = 5;
/// The Peer's message saved from A to Saved Messages.
pub const FAKE_SAVED_FROM_A: i32 = 13;
/// The fake test bot (#219), hosted by the fake Serverless: its CLI token,
/// id and username.
pub const FAKE_TEST_BOT_TOKEN: &str = "app7000001:fake-serverless-secret-of-the-test-bot";
pub const FAKE_TEST_BOT_ID: i64 = 7_000_001;
pub const FAKE_TEST_BOT_USERNAME: &str = "tgmcp_accept_bot";
/// A token whose app id (7000002) isn't its bot's id (7000001).
pub const FAKE_MISMATCHED_BOT_TOKEN: &str = "app7000002:fake-serverless-secret-of-the-test-bot";

/// The fake @BotFather (its real id).
pub const FAKE_BOT: ChatId = ChatId::User(93_372_553);
/// The Peer's message in G that mentions the Test account, unseen.
pub const FAKE_G_MENTION: i32 = 12;
/// [`fixtures::PUBLIC_CHANNEL`]: public, not joined.
pub const FAKE_PUBLIC: ChatId = ChatId::Channel(9004);
/// A public channel Telegram recommends for [`FAKE_PUBLIC`] (`similar`).
pub const FAKE_SIMILAR: ChatId = ChatId::Channel(9005);

/// `one-message`'s long post in the forum's General Topic (#189).
pub const FAKE_ONE_LONG: i32 = 20;
/// `one-message`'s album there, oldest first; the caption is on
/// [`fixtures::one_message::CAPTION_AT`].
pub const FAKE_ONE_ALBUM: [i32; 3] = [21, 22, 23];
/// Its album id.
const FAKE_ONE_GROUP: i64 = 189;

fn summary(id: ChatId, title: &str, kind: ChatKind) -> ChatSummary {
    ChatSummary {
        id: id.to_string(),
        title: title.into(),
        kind,
        username: None,
        is_self: false,
        unread_count: 0,
        unread_mentions: 0,
        unread_reactions: 0,
        pinned: false,
        muted: false,
        marked_unread: false,
        last_message: None,
    }
}

fn message(id: i32, text: &str, topic: Option<i32>, from: Option<ChatId>) -> RawHistoryMessage {
    RawHistoryMessage {
        comments: None,
        post_author: None,
        id,
        date: 1_793_923_200 + id * 60,
        from,
        out: from.is_none(),
        text: text.into(),
        media: None,
        reply_to: None,
        reply_elsewhere: None,
        forwarded: false,
        forwarded_from: None,
        edited: false,
        reactions: Vec::new(),
        pinned: false,
        topic,
    }
}

/// `s22`'s files in A, from the first id on: sent by the Test account itself,
/// so a scenario's "the Peer's newest message in A" stays the fixture's.
/// Only the notes and the table have contents: the fake Telegram session is
/// all of [`FakeData`] as JSON, written at every login, so megabytes here
/// slow every scenario down (#172's first CI run: 367 s instead of 8). The
/// 1.1 MB file, the PDF and the photo are refused before any download; the
/// long file is served as the fake's pattern, which `s22` knows.
fn s22_files(first_id: i32) -> Vec<(RawHistoryMessage, Option<Vec<u8>>)> {
    fixtures::s22::files(fixtures::s22::FAKE_SENTENCE)
        .into_iter()
        .zip(first_id..)
        .map(|(file, id)| {
            let size = Some(file.bytes.len() as u64);
            let media = if file.photo {
                Media {
                    size_bytes: size,
                    width: Some(64),
                    height: Some(64),
                    ..Media::from(MediaKind::Photo)
                }
            } else {
                Media {
                    size_bytes: size,
                    mime_type: Some(file.mime_type.into()),
                    file_name: Some(file.name.into()),
                    ..Media::from(MediaKind::Document)
                }
            };
            (
                RawHistoryMessage {
                    media: Some(media),
                    ..message(id, "", None, None)
                },
                [fixtures::s22::NOTES, fixtures::s22::TABLE]
                    .contains(&file.name)
                    .then_some(file.bytes),
            )
        })
        .collect()
}

/// `one-message`'s long post and album in the forum's General Topic, sent
/// by the Test account itself.
fn one_message_posts() -> Vec<RawHistoryMessage> {
    use fixtures::one_message::{CAPTION_AT, FAKE_MARKER, caption, long_post};
    let mut posts = vec![message(FAKE_ONE_LONG, &long_post(FAKE_MARKER), None, None)];
    posts.extend(FAKE_ONE_ALBUM.iter().enumerate().map(|(i, &id)| {
        let text = if i == CAPTION_AT {
            caption(FAKE_MARKER)
        } else {
            String::new()
        };
        RawHistoryMessage {
            media: Some(Media {
                width: Some(64),
                height: Some(64),
                ..Media::from(MediaKind::Photo)
            }),
            ..message(id, &text, None, None)
        }
    }));
    posts
}

/// Message ids of private chats and basic groups are one sequence per
/// account, as on Telegram: A has 1 and `s22`'s files 6 to 11, B 2, G 3 to
/// 5, 12 (G's unread mention, #162); Saved Messages 13; the forum (a
/// channel) counts on its own: `one-message`'s posts are 20 to 23.
/// The Test account with the fixtures `cargo accept fixtures` makes on real
/// Telegram: A (the Peer's chat), B, the forum with Releases, G with 👍 only,
/// the Chat folder Work, and Saved Messages.
pub fn test_account_with_fixtures() -> FakeData {
    let peer = ChatId::User(PEER);
    let saved = ChatId::User(TEST_ACCOUNT);
    let (files, contents): (Vec<_>, Vec<_>) = s22_files(6).into_iter().unzip();
    let ids: Vec<i32> = files.iter().map(|m| m.id).collect();
    let mut a = vec![message(1, fixtures::A_HELLO, None, Some(peer))];
    a.extend(files);
    let data = FakeData::new(test_account())
        .with_chats(vec![
            ChatSummary {
                is_self: true,
                ..summary(saved, "Saved Messages", ChatKind::Private)
            },
            ChatSummary {
                username: Some("tgmcp_peer".into()),
                ..summary(peer, "Peer", ChatKind::Private)
            },
            summary(FAKE_B, fixtures::B, ChatKind::Group),
            summary(FAKE_FORUM, fixtures::FORUM, ChatKind::Supergroup),
            summary(FAKE_G, fixtures::G, ChatKind::Group),
        ])
        .with_messages(peer, a)
        .with_pictures(
            FAKE_FORUM,
            FAKE_ONE_ALBUM
                .iter()
                .map(|&message_id| FakePicture {
                    message_id,
                    grouped_id: Some(FAKE_ONE_GROUP),
                    sizes: None,
                })
                .collect(),
        )
        // The fake takes no forwards at run time: `saved` finds this one,
        // the Peer's fixture message saved from A.
        .with_messages(
            saved,
            vec![RawHistoryMessage {
                forwarded: true,
                forwarded_from: Some(peer),
                ..message(FAKE_SAVED_FROM_A, fixtures::A_HELLO, None, Some(saved))
            }],
        )
        .with_messages(FAKE_B, vec![message(2, "hello B", None, None)])
        .with_messages(
            FAKE_FORUM,
            vec![
                message(2, "hello forum", None, None),
                message(
                    FAKE_RELEASES,
                    "[service message]",
                    Some(FAKE_RELEASES),
                    None,
                ),
                message(
                    11,
                    "tgmcp-accept · release notes",
                    Some(FAKE_RELEASES),
                    None,
                ),
            ]
            .into_iter()
            .chain(one_message_posts())
            .collect(),
        )
        .with_topics(
            FAKE_FORUM,
            vec![
                FakeTopic::new(FAKE_RELEASES, fixtures::RELEASES),
                FakeTopic::new(1, "General"),
            ],
        )
        .with_messages(
            FAKE_G,
            (1..=3)
                .map(|n| message(2 + n, &fixtures::g_message(n), None, None))
                .chain([message(
                    FAKE_G_MENTION,
                    "tgmcp-accept · the Peer mentions you",
                    None,
                    Some(peer),
                )])
                .collect(),
        )
        // The fake takes no messages or reactions at run time: `unread`
        // finds these, the Peer's mention and a reaction on G's third.
        .with_unread_mentions(FAKE_G, &[FAKE_G_MENTION])
        .with_unread_reactions(FAKE_G, &[5])
        // Who read and reacted to the Test account's messages: in A the
        // first of `s22`'s files, in G its third message.
        .with_audience(
            peer,
            FakeAudience {
                message_id: FAKE_AUDIENCE_A,
                read: FakeRead::At(1_793_923_200 + 3600),
                reactions: Ok(vec![(
                    peer,
                    Reaction::Emoji("👍".into()),
                    1_793_923_200 + 3660,
                )]),
            },
        )
        .with_audience(
            FAKE_G,
            FakeAudience {
                message_id: FAKE_AUDIENCE_G,
                read: FakeRead::Readers(vec![(peer, 1_793_923_200 + 3600)]),
                reactions: Ok(vec![(
                    peer,
                    Reaction::Emoji(fixtures::G_REACTION.into()),
                    1_793_923_200 + 3660,
                )]),
            },
        )
        .with_public(vec![
            ChatSummary {
                username: Some(fixtures::PUBLIC_CHANNEL.into()),
                ..summary(FAKE_PUBLIC, "Telegram News", ChatKind::Channel)
            },
            ChatSummary {
                username: Some("telegram_tips".into()),
                ..summary(FAKE_SIMILAR, "Telegram Tips", ChatKind::Channel)
            },
        ])
        .with_recommendations(FAKE_PUBLIC, vec![FAKE_SIMILAR])
        // Like Telegram's own channel: the Test account may not pin there.
        .with_no_pin_rights(FAKE_PUBLIC)
        .with_messages(
            FAKE_PUBLIC,
            (1..=3)
                .map(|n| {
                    message(
                        n,
                        &format!("Telegram news {n} {}", fixtures::PUBLIC_HASHTAG),
                        None,
                        None,
                    )
                })
                .collect(),
        )
        .with_allowed_reactions(FAKE_G, &[fixtures::G_REACTION])
        .with_contacts(vec![ChatSummary {
            username: Some(fixtures::PUBLIC_BOT.into()),
            ..summary(FAKE_BOT, "BotFather", ChatKind::Bot)
        }])
        .with_profile(
            FAKE_BOT,
            FakeProfile {
                profile: RawProfile {
                    bot: true,
                    bot_commands: [
                        (fixtures::PUBLIC_BOT_COMMAND, "create a new bot"),
                        ("mybots", "edit your bots"),
                    ]
                    .into_iter()
                    .map(|(command, description)| BotCommand {
                        command: command.into(),
                        description: description.into(),
                    })
                    .collect(),
                    ..RawProfile::default()
                },
                common_chats: Vec::new(),
            },
        )
        // The Test account made G and the forum and added the Peer.
        .with_members(FAKE_G, fixture_members(Some(TEST_ACCOUNT)))
        // A supergroup's plain member names nobody who added them.
        .with_members(FAKE_FORUM, fixture_members(None))
        .with_chat_folders(vec![FakeChatFolder {
            id: FAKE_WORK,
            title: fixtures::WORK.into(),
            emoji: None,
            rules: false,
            pinned: Vec::new(),
            included: vec![peer, FAKE_FORUM],
            excluded: Vec::new(),
        }]);
    ids.into_iter()
        .zip(contents)
        .filter_map(|(id, bytes)| Some((id, bytes?)))
        .fold(data, |data, (id, bytes)| {
            data.with_file_contents(peer, id, bytes)
        })
}

/// The members of G and of the forum: the Test account, which made them,
/// and the Peer it added on the fixtures' day (`inviter`: who Telegram
/// says added it).
fn fixture_members(inviter: Option<i64>) -> FakeMembers {
    let member = |account: Account, role, detail| FakeMember {
        id: account.id,
        name: account.display_name(),
        username: account.username,
        bot: false,
        role,
        detail,
    };
    FakeMembers {
        members: vec![
            member(test_account(), Role::Creator, MemberDetail::default()),
            member(
                peer(),
                Role::Member,
                MemberDetail {
                    joined: Some(1_793_923_200),
                    inviter,
                    ..MemberDetail::default()
                },
            ),
        ],
        ..FakeMembers::default()
    }
}

impl Default for FakeWorldBuilder {
    fn default() -> Self {
        Self {
            test_data: test_account_with_fixtures(),
            password: Some(FakePassword {
                password: CLOUD_PASSWORD.into(),
                hint: Some("a staple".into()),
                flood_after: None,
            }),
            driver_accepts: true,
            driver_claims: TEST_ACCOUNT,
            misses_bold: false,
            bot_mismatch: false,
        }
    }
}

impl FakeWorldBuilder {
    /// What the Driver's logins come out as (by default the Test account).
    /// The Driver still says it is the Test account: this is how a Grant
    /// whose `whoami` is someone else is made, for the interlock.
    pub fn login_as(mut self, data: FakeData) -> Self {
        self.test_data = data;
        self
    }

    /// A Driver logged into another account than the Test account.
    pub fn driver_is(mut self, account: i64) -> Self {
        self.driver_claims = account;
        self
    }

    /// A Driver that reads Drafts without their first bold entity, as if
    /// Telegram had lost it.
    pub fn driver_misses_bold(mut self) -> Self {
        self.misses_bold = true;
        self
    }

    /// The test bot's token is `app7000002:…`, while `getMe` says bot
    /// 7000001: the `bot-token` guard must refuse it.
    pub fn bot_token_of_another_app(mut self) -> Self {
        self.bot_mismatch = true;
        self
    }

    /// A Driver that never accepts a QR login.
    pub fn idle_driver(mut self) -> Self {
        self.driver_accepts = false;
        self
    }

    /// Telegram answers the Test account's first Cloud password with
    /// `FLOOD_WAIT_30`.
    pub fn password_flood(mut self) -> Self {
        if let Some(p) = self.password.as_mut() {
            p.flood_after = Some(0);
        }
        self
    }

    pub async fn start(self) -> Result<FakeWorld> {
        let accepted: Accepted = Arc::new(Mutex::new(HashMap::new()));
        let account_names = [
            Some(self.test_data.account.first_name.clone()),
            self.test_data.account.last_name.clone(),
            self.test_data.account.username.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let test_login = match self.password {
            Some(p) => FakeLogin::with_password(self.test_data, p),
            None => FakeLogin::new(self.test_data),
        };
        let connector = FakeConnector::default();
        let driver = Arc::new(FakeParty {
            connector: connector.clone(),
            misses_bold: self.misses_bold,
            account: self.driver_claims,
            login: test_login,
            accepted: accepted.clone(),
            accepts: self.driver_accepts,
        });
        let peer = Arc::new(FakeParty {
            connector: connector.clone(),
            misses_bold: false,
            account: PEER,
            login: FakeLogin::new(FakeData::new(peer())),
            accepted: accepted.clone(),
            accepts: true,
        });
        let login = Arc::new(GatedLogin {
            accepted,
            connector: connector.clone(),
        });
        let serverless = FakeServerless::start().await?;
        let bot_token = if self.bot_mismatch {
            FAKE_MISMATCHED_BOT_TOKEN
        } else {
            FAKE_TEST_BOT_TOKEN
        };
        serverless.add_bot(bot_token, FAKE_TEST_BOT_ID, FAKE_TEST_BOT_USERNAME);
        let client = serverless.client();
        let (server, mut keep, observed, restart) =
            serve(login, connector.clone(), client.clone()).await?;
        keep.push(Box::new(serverless));
        Ok(FakeWorld {
            world: Arc::new(World {
                name: "fake",
                label: "fake world".into(),
                server,
                driver,
                peer,
                test_account: TEST_ACCOUNT,
                peer_account: PEER,
                cloud_password: Some(Zeroizing::new(CLOUD_PASSWORD.into())),
                poll_every: Duration::from_millis(10),
                login_timeout: Duration::from_secs(3),
                lease: crate::lease::Terms {
                    ttl: Duration::from_secs(30),
                    wait: Duration::from_millis(300),
                    poll: Duration::from_millis(20),
                },
                observed: Some(observed),
                restart: Some(restart),
                account_names,
                bot: Some(TestBot {
                    token: Zeroizing::new(bot_token.into()),
                    serverless: client,
                }),
                _keep: keep,
            }),
            connector,
        })
    }
}

impl FakeWorld {
    pub fn builder() -> FakeWorldBuilder {
        FakeWorldBuilder::default()
    }

    /// The default Fake world: the Test account (with a Cloud password) and
    /// the Peer (without one).
    pub async fn start() -> Result<Self> {
        Self::builder().start().await
    }
}

/// Every request comes from 127.0.0.1, so the per-IP limits of the anonymous
/// endpoints are lifted, as in the server's own tests.
const RELAXED_LIMITS: &[(&str, &str)] = &[
    ("TG_MCP_AUTHORIZE_PER_MINUTE", "10000"),
    ("TG_MCP_AUTHORIZE_BURST", "10000"),
    ("TG_MCP_REGISTER_PER_MINUTE", "10000"),
    ("TG_MCP_REGISTER_BURST", "10000"),
    ("TG_MCP_TOKEN_PER_MINUTE", "10000"),
    ("TG_MCP_TOKEN_BURST", "10000"),
    ("TG_MCP_MEDIA_PER_MINUTE", "10000"),
    ("TG_MCP_MEDIA_BURST", "10000"),
    ("TG_MCP_CONSENT_CHATS_PER_MINUTE", "10000"),
    ("TG_MCP_CONSENT_CHATS_BURST", "10000"),
    ("TG_MCP_ACCOUNT_WRITES_PER_10_MIN", "1000"),
    ("TG_MCP_CHAT_SENDS_PER_MINUTE", "100"),
];

type Keep = Vec<Box<dyn std::any::Any + Send + Sync>>;

/// The in-process server under test: one port and one database, restartable
/// with other variables ([`Restart`]).
struct FakeServer {
    addr: SocketAddr,
    base: String,
    dir: tempfile::TempDir,
    login: Arc<dyn Login>,
    connector: FakeConnector,
    /// The fake Serverless the server checks bot tokens with.
    serverless: Serverless,
    /// The running server's shutdown, and the task serving it.
    running: tokio::sync::Mutex<(CancellationToken, tokio::task::JoinHandle<()>)>,
}

impl FakeServer {
    /// Serves on `listener` with `env` over the usual variables.
    async fn serve(
        &self,
        listener: tokio::net::TcpListener,
        env: &[(&str, &str)],
    ) -> Result<(CancellationToken, tokio::task::JoinHandle<()>)> {
        let config = fake_config(&self.base, env)?;
        let pool = db::open(&self.dir.path().join("tg-mcp.db")).await?;
        let vault = Arc::new(Vault::new(pool.clone(), TokenTtl::default()));
        let deps = Deps {
            vault,
            clients: ClientRegistry::new(pool),
            login: self.login.clone(),
            connector: Arc::new(self.connector.clone()),
            stt: None,
            serverless: self.serverless.clone(),
        };
        let shutdown = CancellationToken::new();
        let app = tg_mcp::app(&config, deps, shutdown.clone());
        let stop = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(stop.cancelled_owned())
            .await;
        });
        Ok((shutdown, task))
    }
}

#[async_trait]
impl Restart for FakeServer {
    async fn restart(&self, env: &[(&str, &str)]) -> Result<()> {
        let mut running = self.running.lock().await;
        running.0.cancel();
        // An MCP session still open would hold a graceful shutdown up.
        let task = &mut running.1;
        if tokio::time::timeout(Duration::from_secs(5), &mut *task)
            .await
            .is_err()
        {
            task.abort();
        }
        let listener = tokio::net::TcpListener::bind(self.addr).await?;
        *running = self.serve(listener, env).await?;
        Ok(())
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        if let Ok(running) = self.running.try_lock() {
            running.0.cancel();
        }
    }
}

/// The server's configuration: the fake Telegram, relaxed limits, and `env` over them.
fn fake_config(base: &str, env: &[(&str, &str)]) -> Result<Config> {
    Config::from_lookup(
        |key| {
            if let Some((_, v)) = env.iter().find(|(k, _)| *k == key) {
                return Some(v.to_string());
            }
            match key {
                "TG_MCP_PUBLIC_URL" => Some(base.to_string()),
                "TG_MCP_FAKE_TELEGRAM" => Some("1".into()),
                _ => RELAXED_LIMITS
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string()),
            }
        },
        None,
    )
}

async fn serve(
    login: Arc<dyn Login>,
    connector: FakeConnector,
    serverless: Serverless,
) -> Result<(Server, Keep, Observed, Arc<dyn Restart>)> {
    let dir = tempfile::tempdir()?;
    let log = capture_logs();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let db = dir.path().join("tg-mcp.db");
    let mut server = FakeServer {
        addr,
        base: base.clone(),
        dir,
        login,
        connector,
        serverless,
        running: tokio::sync::Mutex::new((CancellationToken::new(), tokio::spawn(async {}))),
    };
    *server.running.get_mut() = server.serve(listener, &[]).await?;
    let server = Arc::new(server);
    let observed = Observed {
        log: LogSource::Memory(log),
        db,
    };
    Ok((
        Server { base },
        vec![Box::new(server.clone())],
        observed,
        server,
    ))
}

/// Every in-process server of this process logs into one buffer, as the
/// server process does to its output. Runs only look for their own texts in
/// it, so worlds side by side don't confuse each other.
fn capture_logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: std::sync::OnceLock<Arc<Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
    LOGS.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let sink = buf.clone();
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("tg_mcp=debug,info"))
            .with_ansi(false)
            .with_writer(move || BufWriter(sink.clone()))
            .try_init();
        buf
    })
    .clone()
}

struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The QR tokens accepted so far, each with the login of whoever accepted it.
type Accepted = Arc<Mutex<HashMap<String, FakeLogin>>>;

/// A fake Telegram login that waits until a fake party accepts its QR, and
/// then logs in as that party, as Telegram does.
struct GatedLogin {
    accepted: Accepted,
    /// A finished login is a new session: alive, whatever was logged out before.
    connector: FakeConnector,
}

#[async_trait]
impl Login for GatedLogin {
    async fn start(&self) -> Result<Box<dyn LoginAttempt>, TgError> {
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).expect("the OS has randomness");
        Ok(Box::new(GatedAttempt {
            token: URL_SAFE_NO_PAD.encode(token),
            inner: None,
            accepted: self.accepted.clone(),
            connector: self.connector.clone(),
        }))
    }
}

struct GatedAttempt {
    token: String,
    /// The login of whoever accepted the QR, once someone did.
    inner: Option<Box<dyn LoginAttempt>>,
    accepted: Accepted,
    connector: FakeConnector,
}

#[async_trait]
impl LoginAttempt for GatedAttempt {
    async fn poll(&mut self) -> Result<LoginState, TgError> {
        if self.inner.is_none() {
            let by = self.accepted.lock().unwrap().get(&self.token).cloned();
            let Some(login) = by else {
                return Ok(LoginState::WaitingForScan {
                    qr_url: format!("tg://login?token={}", self.token),
                });
            };
            let mut inner = login.start().await?;
            // The fake shows its own QR once first; that was ours.
            inner.poll().await?;
            self.inner = Some(inner);
        }
        let state = self.inner.as_mut().expect("set above").poll().await?;
        if let LoginState::LoggedIn(logged_in) = &state {
            self.connector.new_session(logged_in.account.id);
        }
        Ok(state)
    }

    async fn submit_password(&mut self, password: Zeroizing<String>) -> Result<LoggedIn, TgError> {
        let logged_in = match self.inner.as_mut() {
            Some(inner) => inner.submit_password(password).await?,
            None => return Err(TgError::Upstream("not waiting for a cloud password".into())),
        };
        self.connector.new_session(logged_in.account.id);
        Ok(logged_in)
    }
}

/// A fake Test account (the Driver) or Peer: accepting a QR logs it in.
struct FakeParty {
    /// The fake Telegram's records (Drafts), as this account sees them.
    connector: FakeConnector,
    /// Reads Drafts without their first bold entity (to prove a scenario
    /// notices a lost entity).
    misses_bold: bool,
    account: i64,
    login: FakeLogin,
    accepted: Accepted,
    accepts: bool,
}

#[async_trait]
impl Party for FakeParty {
    async fn account_id(&self) -> Result<i64> {
        Ok(self.account)
    }

    async fn accept_login(&self, qr_url: &str) -> Result<()> {
        let token = crate::world::login_token(qr_url)?;
        if self.accepts {
            self.accepted
                .lock()
                .unwrap()
                .insert(token, self.login.clone());
        }
        Ok(())
    }
}

#[async_trait]
impl Driver for FakeParty {
    async fn draft(&self, chat: &str, topic: Option<i32>) -> Result<Option<SeenDraft>> {
        let chat = parse_chat(chat)?;
        // The server stores a General Draft without a Topic.
        let topic = topic.filter(|t| *t != 1);
        let found = self
            .connector
            .drafts()
            .of(self.account)
            .into_iter()
            .find(|d| d.chat == chat && d.topic == topic);
        Ok(found.map(|d| {
            let mut entities = seen_entities(&d.text);
            if self.misses_bold
                && let Some(i) = entities.iter().position(|e| e.kind == EntityKind::Bold)
            {
                entities.remove(i);
            }
            SeenDraft {
                text: d.text.text,
                entities,
                reply_to: d.reply_to,
            }
        }))
    }

    /// The fake public bot is one of the fake Test account's contacts; the
    /// fake world can't tell its commands apart from the server's.
    async fn public_bot(&self, username: &str) -> Result<PublicBot> {
        anyhow::ensure!(username == fixtures::PUBLIC_BOT, "no fake @{username}");
        Ok(PublicBot {
            chat_id: tg_mcp::tg::fake::fake_issued_id(FAKE_BOT),
            commands: None,
        })
    }

    async fn delete_message(&self, _chat: &str, _id: i64) -> Result<()> {
        // The fake Telegram keeps what was sent as its record; nothing to undo.
        Ok(())
    }

    /// Only what the Test account sent at run time: the fake's seeded history
    /// is the server's to read.
    /// The Test account's own polls, sent at run time: the fake world has
    /// no others.
    async fn poll(&self, chat: &str, id: i64) -> Result<Option<SeenPoll>> {
        let chat = parse_chat(chat)?;
        Ok(self
            .connector
            .sent()
            .of(self.account)
            .into_iter()
            .find(|m| m.chat == chat && i64::from(m.id) == id)
            .and_then(|m| m.poll)
            .map(|poll| SeenPoll {
                question: poll.question,
                options: poll.options,
                multiple: poll.multiple,
                anonymous: poll.anonymous,
                quiz: poll.quiz,
                chosen: poll.vote,
            }))
    }

    async fn message(&self, chat: &str, id: i64) -> Result<Option<SeenMessage>> {
        let chat = parse_chat(chat)?;
        Ok(self
            .connector
            .sent()
            .of(self.account)
            .into_iter()
            .find(|m| m.chat == chat && i64::from(m.id) == id)
            .map(|m| SeenMessage {
                entities: seen_entities(&m.text),
                text: m.text.text,
                topic: m.topic,
                reply_to: m.reply_to,
            }))
    }

    async fn my_reaction(&self, chat: &str, id: i64) -> Result<Option<String>> {
        let chat = parse_chat(chat)?;
        let id = i32::try_from(id)?;
        Ok(self.connector.reactions().on(self.account, chat, id))
    }

    /// The fake keeps no service messages: a pinned message stands for its
    /// own notice.
    async fn pin_notice(&self, chat: &str, id: i64) -> Result<Option<i32>> {
        let chat = parse_chat(chat)?;
        let id = i32::try_from(id)?;
        Ok(self.connector.pins().on(self.account, chat, id).map(|_| id))
    }

    async fn pinned(&self, chat: &str, id: i64) -> Result<Option<bool>> {
        let chat = parse_chat(chat)?;
        let id = i32::try_from(id)?;
        Ok(Some(
            self.connector.pins().on(self.account, chat, id).is_some(),
        ))
    }

    /// The last `mark_read` of the chat (or Topic); "up to the latest" reads
    /// as `i32::MAX`, the fake having no newest message to name. The fake
    /// keeps no unread badge.
    async fn read_state(&self, chat: &str, topic: Option<i32>) -> Result<ReadState> {
        let chat = parse_chat(chat)?;
        let up_to = self
            .connector
            .reads()
            .of(self.account)
            .into_iter()
            .rev()
            .find(|r| r.chat == chat && r.topic.unwrap_or(1) == topic.unwrap_or(1))
            .map(|r| r.up_to.unwrap_or(i32::MAX))
            .unwrap_or(0);
        Ok(ReadState {
            up_to,
            unread: None,
        })
    }

    async fn server_sessions_since(&self, _since: i64) -> Result<usize> {
        // A revoked Grant's fake session is logged out (FakeConnector records
        // it); no other session of the server exists in the fake.
        Ok(0)
    }

    async fn type_draft(&self, chat: &str, text: &str) -> Result<()> {
        let chat = parse_chat(chat)?;
        self.connector
            .drafts()
            .type_elsewhere(self.account, chat, None, text);
        Ok(())
    }

    async fn saved_draft(&self) -> Result<Option<String>> {
        let me = ChatId::User(self.account);
        Ok(self
            .connector
            .drafts()
            .of(self.account)
            .into_iter()
            .find(|d| d.chat == me && d.topic.is_none())
            .map(|d| d.text.text))
    }

    async fn set_saved_draft(&self, text: &str) -> Result<()> {
        self.connector.drafts().type_elsewhere(
            self.account,
            ChatId::User(self.account),
            None,
            text,
        );
        Ok(())
    }
}
#[async_trait]
impl Peer for FakeParty {
    /// The fake Telegram takes no messages at run time: the Peer's message in
    /// A is the one the fixtures seed.
    async fn say_to_test_account(&self, _test_account: i64, _text: &str) -> Result<()> {
        Ok(())
    }

    /// What the Test account sent at run time, wherever it went: the fake
    /// Peer doesn't tell places apart.
    async fn file_from_test_account(
        &self,
        test_account: i64,
        _place: PeerPlace,
        caption: &str,
    ) -> Result<Option<SeenFile>> {
        Ok(self
            .connector
            .sent()
            .of(test_account)
            .into_iter()
            .rev()
            .find(|m| m.text.text == caption)
            .and_then(|m| m.media)
            .map(|media| SeenFile {
                kind: media.kind.name().into(),
                name: (media.kind == SendKind::Document).then_some(media.name),
                size: (media.kind == SendKind::Document)
                    .then(|| u64::try_from(media.size).unwrap_or(0)),
                duration_s: media.duration_s,
            }))
    }

    async fn received_from_test_account(&self, test_account: i64, text: &str) -> Result<bool> {
        let peer = ChatId::User(self.account);
        Ok(self
            .connector
            .sent()
            .of(test_account)
            .iter()
            .any(|m| m.chat == peer && m.text.text == text))
    }

    /// What the Test account sent at run time, edited or not.
    async fn edited_from_test_account(
        &self,
        test_account: i64,
        text: &str,
    ) -> Result<Option<bool>> {
        let peer = ChatId::User(self.account);
        Ok(self
            .connector
            .sent()
            .of(test_account)
            .iter()
            .rev()
            .find(|m| m.chat == peer && m.text.text == text)
            .map(|m| m.edited))
    }

    async fn post(
        &self,
        _test_account: i64,
        _place: PeerPlace,
        _text: &str,
    ) -> Result<Option<i32>> {
        Ok(None)
    }

    /// The fake Telegram takes no messages at run time: G's unread mention
    /// is a seeded one.
    async fn mention(&self, _: i64, _: PeerPlace, _text: &str) -> Result<Option<i32>> {
        Ok(None)
    }

    /// Nor reads: the audiences of A's and G's messages are seeded ones.
    async fn read_place(&self, _: i64, _: PeerPlace) -> Result<bool> {
        Ok(false)
    }

    /// Nor reactions: G's unread reaction is a seeded one.
    async fn react_to(&self, _: i64, _: PeerPlace, _: &str, _: &str) -> Result<bool> {
        Ok(false)
    }

    async fn send_file_to(&self, _: i64, _: PeerPlace, _: &PeerFile) -> Result<Option<i32>> {
        Ok(None)
    }

    /// Nor albums: `one-message`'s album in the forum is the seeded one.
    async fn send_album(
        &self,
        _: i64,
        _: PeerPlace,
        _: &[PeerFile],
        _: usize,
        _: &str,
    ) -> Result<Option<Vec<i32>>> {
        Ok(None)
    }

    /// The fake Telegram takes no messages at run time: `s22`'s files in A
    /// are the seeded ones.
    async fn send_file(&self, _test_account: i64, _file: &PeerFile) -> Result<Option<i32>> {
        Ok(None)
    }

    async fn post_clip(
        &self,
        _test_account: i64,
        _clip: crate::world::Clip,
    ) -> Result<Option<i32>> {
        Ok(None)
    }

    async fn delete_posts(&self, _: i64, _: PeerPlace, _ids: &[i32]) -> Result<()> {
        Ok(())
    }

    async fn read_by_test_account(
        &self,
        _test_account: i64,
    ) -> Result<Option<crate::world::OutboxRead>> {
        Ok(None)
    }
}

/// The fake's formatting entities as the harness compares them.
fn seen_entities(text: &tg_mcp::tg::markdown::FormattedText) -> Vec<SeenEntity> {
    text.entities
        .iter()
        .map(|e| {
            let (kind, url) = match &e.kind {
                Markdown::Bold => (EntityKind::Bold, None),
                Markdown::Italic => (EntityKind::Italic, None),
                Markdown::Code => (EntityKind::Code, None),
                Markdown::Pre { .. } => (EntityKind::Pre, None),
                Markdown::TextUrl { url } => (EntityKind::TextUrl, Some(url.clone())),
            };
            SeenEntity {
                kind,
                offset: e.offset as usize,
                length: e.length as usize,
                url,
            }
        })
        .collect()
}

/// A chat id as the server issues it, as the fake Telegram names it.
fn parse_chat(chat: &str) -> Result<ChatId> {
    Ok(crate::world::chat_ref(chat)?.chat())
}
