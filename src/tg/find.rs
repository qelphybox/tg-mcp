//! Finding Chats by name or @username, or by what a user pastes: a t.me
//! link or an invite link (`find_chats`), independent of grammers/TL
//! (ADR-0004: Telegram searches, we keep no index).
//!
//! Words are one `contacts.search` call. Its answer has two lists:
//! `my_results`, the Account's own Chats and contacts that match, and
//! `results`, public Chats and users found globally, which may include ones
//! the Account hasn't joined and may repeat its own. Only `my_results` is kept
//! for words. A whole `@username` not among them, and a `t.me/name` link, is
//! one `contacts.resolveUsername` (#165): a public Chat the Account hasn't
//! joined comes back marked `joined: false`, readable but never joined. An
//! invite link is previewed with `messages.checkChatInvite`, never imported.
//! Which Chats are shown, once each, and the ids handed out are decided here;
//! the fake answers the same requests with a model of Telegram.

use std::collections::HashSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    TgError,
    chats::{ChatId, ChatKind, ChatRef, RawPeer, fallback_kind},
    messages::{Issuer, KnownHashes},
};

/// One Chat or contact found: the part of a list_chats Chat that names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FoundChat {
    /// Pass this to the other tools.
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: ChatKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// `false`: a public group or channel the account isn't in. It can be
    /// read (get_messages, get_chat_info, get_media) but is never joined.
    /// Absent: the account is in it (or it is a user).
    #[serde(default = "joined_by_default", skip_serializing_if = "is_joined")]
    pub joined: bool,
    /// From a message link: the message, for get_messages `around_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i32>,
    /// From a message link into a forum: the message's Topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<i32>,
}

fn joined_by_default() -> bool {
    true
}

fn is_joined(joined: &bool) -> bool {
    *joined
}

/// What `find_chats` answers: the matching Chats in Telegram's order. No
/// paging: `limit` is all there is.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct FoundChats {
    pub chats: Vec<FoundChat>,
    /// Only for an invite link: what Telegram shows of the Chat before
    /// joining. Nothing is ever joined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<InvitePreview>,
}

/// An invite link's Chat as `messages.checkChatInvite` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitePreview {
    pub title: String,
    #[serde(rename = "type")]
    pub kind: ChatKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_count: Option<i32>,
    /// Whether the account is in it already (then it is in `chats` too).
    pub joined: bool,
    /// The Chat's description, if the invite shows one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

/// How many peers `contacts.search` is asked for, whatever the caller's
/// `limit`: Telegram doesn't document whether its `limit` caps each list or
/// both together, so global results must not be able to crowd out the
/// Account's own. The page is cut to the caller's `limit` here.
pub const TELEGRAM_LIMIT: i32 = 50;

/// One `contacts.search` call, as its TL parameters (`broadcasts` and `bots`
/// stay unset: no narrowing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindRequest {
    pub q: String,
    pub limit: i32,
}

/// What Telegram answered to one [`FindRequest`] (`contacts.found`).
#[derive(Debug, Clone, Default)]
pub struct FoundAnswer {
    /// The Account's own Chats and contacts, in Telegram's order.
    pub my_results: Vec<ChatId>,
    /// Global results: public Chats and users, joined or not. Shown only
    /// when asked for (`public`, #166), after the Account's own.
    pub results: Vec<ChatId>,
    /// The groups and channels of the answer the Account isn't in (their
    /// `left` flag): shown with `joined: false`.
    pub left: Vec<ChatId>,
    /// The answer's `users` and `chats`: they may not describe every peer,
    /// and min peers come without a usable access hash.
    pub peers: Vec<RawPeer>,
}

/// Telegram's `QUERY_TOO_SHORT`, as the tools report it.
pub const QUERY_TOO_SHORT: &str = "Telegram refuses so short a query for its chat search: give \
more of the name, title or @username.";

/// What a `find_chats` query asks for ([`parse`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// The beginning of a name, title or @username: `contacts.search`.
    Words(String),
    /// `@name` with a whole username: searched like words, then resolved if
    /// none of the Account's own matches has exactly that username.
    Username(String),
    /// A t.me link to a Chat, or to one of its messages (in a Topic).
    Link {
        chat: LinkChat,
        topic: Option<i32>,
        message_id: Option<i32>,
    },
    /// An invite link's hash (`t.me/+hash`, `t.me/joinchat/hash`).
    Invite(String),
}

/// The Chat a t.me link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkChat {
    /// `t.me/name`: a public Chat or user, by @username.
    Username(String),
    /// `t.me/c/<id>`: a channel or supergroup by id, readable only by its
    /// members (the link carries no access hash).
    Channel(i64),
}

/// The hosts of Telegram's links.
const LINK_HOSTS: [&str; 3] = ["t.me/", "telegram.me/", "telegram.dog/"];

/// t.me paths that are no Chat: sticker sets, proxies, shares and the like.
const NOT_CHATS: [&str; 14] = [
    "addstickers",
    "addemoji",
    "addtheme",
    "addlist",
    "boost",
    "confirmphone",
    "contact",
    "giftcode",
    "invoice",
    "login",
    "proxy",
    "setlanguage",
    "share",
    "socks",
];

/// Telegram's @username syntax: a letter, then letters, digits and
/// underscores, 4 to 32 characters (4 for collectible ones).
pub fn is_username(name: &str) -> bool {
    let mut chars = name.chars();
    (4..=32).contains(&name.len())
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What `query` (trimmed) asks for: a t.me link (with or without
/// `https://`), `@` and a whole username, or words. A link that names no Chat
/// is [`TgError::InvalidInput`].
pub fn parse(query: &str) -> Result<Wanted, TgError> {
    let query = query.trim();
    if let Some(path) = link_path(query) {
        return parse_link(path);
    }
    match query.strip_prefix('@').map(str::trim) {
        Some(name) if is_username(name) => Ok(Wanted::Username(name.to_string())),
        Some(name) => Ok(Wanted::Words(name.to_string())),
        None => Ok(Wanted::Words(query.to_string())),
    }
}

/// The path of a t.me link, after the host.
fn link_path(query: &str) -> Option<&str> {
    let lower = query.to_ascii_lowercase();
    let mut start = 0;
    for scheme in ["https://", "http://"] {
        if lower.starts_with(scheme) {
            start = scheme.len();
        }
    }
    if lower[start..].starts_with("www.") {
        start += "www.".len();
    }
    LINK_HOSTS
        .iter()
        .find(|host| lower[start..].starts_with(*host))
        .map(|host| &query[start + host.len()..])
}

fn parse_link(path: &str) -> Result<Wanted, TgError> {
    let invalid = |why: &str| TgError::InvalidInput(format!("this t.me link {why}"));
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let first = parts.next().ok_or_else(|| invalid("names no chat"))?;
    if let Some(hash) = first.strip_prefix('+') {
        if !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid(
                "is a phone number: find_chats doesn't look up phone numbers",
            ));
        }
        return invite(hash, parts.next());
    }
    if first.eq_ignore_ascii_case("joinchat") {
        let hash = parts.next().unwrap_or_default();
        return invite(hash, parts.next());
    }
    let chat = if first == "c" {
        let id = parts
            .next()
            .and_then(|id| id.parse::<i64>().ok())
            .filter(|id| *id > 0)
            .ok_or_else(|| invalid("has no chat id after /c/"))?;
        LinkChat::Channel(id)
    } else {
        let name = if first == "s" {
            parts.next().unwrap_or_default()
        } else {
            first
        };
        if !is_username(name) || NOT_CHATS.iter().any(|n| name.eq_ignore_ascii_case(n)) {
            return Err(invalid(
                "names no chat: find_chats understands t.me/name, t.me/name/123, t.me/c/123/456 \
                 and invite links",
            ));
        }
        LinkChat::Username(name.to_string())
    };
    let numbers: Vec<&str> = parts.collect();
    let number = |part: &str| {
        part.parse::<i32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("has a message id that isn't one"))
    };
    let (topic, message_id) = match numbers[..] {
        [] => (None, None),
        [message] => (None, Some(number(message)?)),
        [topic, message] => (Some(number(topic)?), Some(number(message)?)),
        _ => return Err(invalid("has more parts than a message link")),
    };
    Ok(Wanted::Link {
        chat,
        topic,
        message_id,
    })
}

fn invite(hash: &str, rest: Option<&str>) -> Result<Wanted, TgError> {
    let valid = (1..=64).contains(&hash.len())
        && hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid || rest.is_some() {
        return Err(TgError::InvalidInput(
            "this invite link is malformed: expected t.me/+HASH or t.me/joinchat/HASH".into(),
        ));
    }
    Ok(Wanted::Invite(hash.to_string()))
}

/// One Chat or user Telegram resolved, and whether the Account is in it.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub peer: RawPeer,
    /// `false` only for a group or channel the Account isn't a member of.
    pub joined: bool,
}

/// What `messages.checkChatInvite` answered.
#[derive(Debug, Clone)]
pub enum RawInvite {
    /// `chatInviteAlready`: the Account is in it.
    Already(Resolved),
    /// `chatInvitePeek`: readable for a while without joining.
    Peek(Resolved),
    /// `chatInvite`: only what the invite shows.
    Preview(InvitePreview),
}

/// What `find_chats` needs of Telegram, one call each, through the Account's
/// limiter. Nothing here may join a Chat.
#[async_trait::async_trait]
pub trait FindSource: Sync {
    /// One `contacts.search`.
    async fn contacts_search(&self, request: FindRequest) -> Result<FoundAnswer, TgError>;
    /// One `contacts.resolveUsername`; `None` when nobody has `name`.
    async fn resolve_username(&self, name: &str) -> Result<Option<Resolved>, TgError>;
    /// A channel or supergroup of the Account's, by id (`t.me/c/<id>`): only
    /// its members can address it.
    async fn own_channel(&self, id: i64) -> Result<Resolved, TgError>;
    /// One `messages.checkChatInvite`: a preview, never a join.
    async fn check_invite(&self, hash: &str) -> Result<RawInvite, TgError>;
}

/// `find_chats` whatever `query` is ([`parse`]): words and `@name` search the
/// Account's own Chats ([`find_chats`]), a whole `@name` not among them and a
/// t.me link resolve the name, an invite link is previewed. At most `limit`.
pub async fn find<S: FindSource + ?Sized>(
    query: &str,
    limit: usize,
    public: bool,
    known: KnownHashes<'_>,
    source: &S,
) -> Result<FoundChats, TgError> {
    if !(1..=TELEGRAM_LIMIT as usize).contains(&limit) {
        return Err(TgError::InvalidInput("limit is out of range".into()));
    }
    match parse(query)? {
        Wanted::Words(words) => {
            find_chats(&words, limit, public, known, |r| source.contacts_search(r)).await
        }
        Wanted::Username(name) => {
            let mut found =
                find_chats(&name, limit, public, known, |r| source.contacts_search(r)).await?;
            let exact = |c: &FoundChat| {
                c.username
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&name))
            };
            if found.chats.iter().any(exact) {
                return Ok(found);
            }
            match source.resolve_username(&name).await {
                Ok(Some(resolved)) => {
                    let chat = found_chat(&resolved, known);
                    found.chats.retain(|c| c.id != chat.id);
                    found.chats.insert(0, chat);
                    found.chats.truncate(limit);
                    Ok(found)
                }
                Ok(None) => Ok(found),
                // A FLOOD_WAIT says how long, even when the search found
                // something: words without `@` search without resolving.
                Err(err) => Err(err),
            }
        }
        Wanted::Link {
            chat,
            topic,
            message_id,
        } => {
            let resolved = match chat {
                LinkChat::Username(name) => {
                    source.resolve_username(&name).await?.ok_or_else(|| {
                        TgError::InvalidInput(format!(
                            "nobody on Telegram has the username @{name}"
                        ))
                    })?
                }
                LinkChat::Channel(id) => source.own_channel(id).await?,
            };
            let mut chat = found_chat(&resolved, known);
            chat.topic = topic;
            chat.message_id = message_id;
            Ok(FoundChats {
                chats: vec![chat],
                invite: None,
            })
        }
        Wanted::Invite(hash) => Ok(match source.check_invite(&hash).await? {
            RawInvite::Already(resolved) | RawInvite::Peek(resolved) => {
                let chat = found_chat(&resolved, known);
                FoundChats {
                    invite: Some(InvitePreview {
                        title: chat.title.clone(),
                        kind: chat.kind,
                        member_count: None,
                        joined: resolved.joined,
                        about: None,
                    }),
                    chats: vec![chat],
                }
            }
            RawInvite::Preview(preview) => FoundChats {
                chats: Vec::new(),
                invite: Some(preview),
            },
        }),
    }
}

/// A resolved peer as a found Chat, with its issued id.
fn found_chat(resolved: &Resolved, known: KnownHashes<'_>) -> FoundChat {
    let peer = &resolved.peer;
    let issuer = Issuer::new(std::slice::from_ref(peer), known);
    FoundChat {
        id: issuer.issue(peer.id, ChatRef::from(peer.id)).to_string(),
        title: peer.title.clone(),
        kind: peer.kind,
        username: peer.username.clone(),
        joined: resolved.joined,
        message_id: None,
        topic: None,
    }
}

/// Find the Account's Chats and contacts matching `query` (already trimmed,
/// without a leading `@`), at most `limit`, with one call sent through `send`;
/// ids the answer leaves without a hash take the one in `known`.
pub async fn find_chats<F, Fut>(
    query: &str,
    limit: usize,
    public: bool,
    known: KnownHashes<'_>,
    send: F,
) -> Result<FoundChats, TgError>
where
    F: FnOnce(FindRequest) -> Fut,
    Fut: Future<Output = Result<FoundAnswer, TgError>>,
{
    if !(1..=TELEGRAM_LIMIT as usize).contains(&limit) {
        return Err(TgError::InvalidInput("limit is out of range".into()));
    }
    let answer = send(FindRequest {
        q: query.to_string(),
        limit: TELEGRAM_LIMIT,
    })
    .await?;
    Ok(assemble(answer, known, limit, public))
}

/// The Account's own matches, then with `public` the global ones, each
/// once, at most `limit`, with issued ids; groups and channels the Account
/// isn't in are marked `joined: false`.
fn assemble(answer: FoundAnswer, known: KnownHashes<'_>, limit: usize, public: bool) -> FoundChats {
    let FoundAnswer {
        my_results,
        // Public Chats the Account hasn't joined only when asked for (#166);
        // its own public ones are in `my_results` already.
        results,
        left,
        peers,
    } = answer;
    let global = if public { results } else { Vec::new() };
    let issuer = Issuer::new(&peers, known);
    let mut seen = HashSet::new();
    // Only a global result may be one the Account isn't in: its own matches
    // read as they always did.
    let chats = my_results
        .into_iter()
        .map(|chat| (chat, true))
        .chain(global.into_iter().map(|chat| (chat, false)))
        .filter(|&(chat, _)| seen.insert(chat))
        .take(limit)
        .map(|(chat, own)| {
            let peer = issuer.peer(chat);
            FoundChat {
                id: issuer.issue(chat, ChatRef::from(chat)).to_string(),
                title: peer.map_or_else(|| "Unknown chat".into(), |p| p.title.clone()),
                kind: peer.map_or_else(|| fallback_kind(chat), |p| p.kind),
                username: peer.and_then(|p| p.username.clone()),
                joined: own || !left.contains(&chat),
                message_id: None,
                topic: None,
            }
        })
        .collect();
    FoundChats {
        chats,
        invite: None,
    }
}

/// How many common chats `messages.getCommonChats` is asked for: get_chat_info
/// shows at most this many.
pub const MAX_COMMON_CHATS: usize = 20;

/// How many similar channels or bots get_chat_info `similar` shows at most.
pub const MAX_SIMILAR: usize = 20;

/// Telegram's recommendations for a channel or a bot, from an answer's
/// peers: in Telegram's order, each once, at most `limit`, with issued ids;
/// those in `left` (groups and channels the Account isn't in) marked
/// `joined: false`.
pub fn similar_chats(
    peers: &[RawPeer],
    left: &[ChatId],
    known: KnownHashes<'_>,
    limit: usize,
) -> FoundChats {
    let mut found = common_chats(peers, known, limit);
    for (chat, peer) in found.chats.iter_mut().zip(unique(peers)) {
        chat.joined = !left.contains(&peer.id);
    }
    found
}

/// `peers` in order, each once.
fn unique(peers: &[RawPeer]) -> impl Iterator<Item = &RawPeer> {
    let mut seen = HashSet::new();
    peers.iter().filter(move |p| seen.insert(p.id))
}

/// The groups and channels the Account shares with a user, from a
/// `messages.getCommonChats` answer's chats: in Telegram's order, each once,
/// at most `limit`, with issued ids (a hash seen before when the answer gives
/// none).
pub fn common_chats(peers: &[RawPeer], known: KnownHashes<'_>, limit: usize) -> FoundChats {
    let issuer = Issuer::new(peers, known);
    let chats = unique(peers)
        .take(limit)
        .map(|p| FoundChat {
            id: issuer.issue(p.id, ChatRef::from(p.id)).to_string(),
            title: p.title.clone(),
            kind: p.kind,
            username: p.username.clone(),
            joined: true,
            message_id: None,
            topic: None,
        })
        .collect();
    FoundChats {
        chats,
        invite: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_chats_are_each_shown_once_marked_when_not_joined() {
        let own = ChatId::Channel(1);
        let stranger = ChatId::Channel(2);
        let peers = [
            peer(stranger, "Stranger", Some(20)),
            peer(own, "Own", Some(10)),
            peer(stranger, "Stranger", Some(20)),
        ];
        let found = similar_chats(&peers, &[stranger], &unknown, 20);
        let joined: Vec<(&str, bool)> = found
            .chats
            .iter()
            .map(|c| (c.title.as_str(), c.joined))
            .collect();
        assert_eq!(joined, [("Stranger", false), ("Own", true)]);
        assert_eq!(
            similar_chats(&peers, &[stranger], &unknown, 1).chats.len(),
            1
        );
    }

    #[test]
    fn common_chats_are_each_shown_once_with_issued_ids() {
        let group = ChatId::Chat(1);
        let channel = ChatId::Channel(2);
        let min = ChatId::Channel(3);
        let peers = [
            peer(group, "Family", None),
            peer(channel, "Team", Some(20)),
            peer(group, "Family", None),
            peer(min, "Min", None),
        ];
        let known = |chat: ChatId| (chat == min).then_some(30);
        let found = common_chats(&peers, &known, 20);
        assert_eq!(
            ids(&found),
            [
                "chat:1".to_string(),
                ChatRef::new(channel, Some(20)).to_string(),
                ChatRef::new(min, Some(30)).to_string(),
            ]
        );
        assert_eq!(found.chats[1].title, "Team");
        assert_eq!(found.chats[1].kind, ChatKind::Channel);
        assert_eq!(common_chats(&peers, &unknown, 1).chats.len(), 1);
    }

    /// No hash seen before: what a cold Live client knows.
    fn unknown(_: ChatId) -> Option<i64> {
        None
    }

    fn peer(id: ChatId, title: &str, hash: Option<i64>) -> RawPeer {
        RawPeer {
            id,
            title: title.into(),
            kind: fallback_kind(id),
            username: None,
            access_hash: hash,
            is_self: false,
        }
    }

    /// The futures here never wait: poll once.
    fn now<T>(future: impl Future<Output = T>) -> T {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        match std::pin::pin!(future).poll(&mut context) {
            std::task::Poll::Ready(value) => value,
            std::task::Poll::Pending => unreachable!("never waits"),
        }
    }

    fn ids(found: &FoundChats) -> Vec<&str> {
        found.chats.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn only_own_matches_are_shown_each_once() {
        let own = ChatId::Channel(1);
        let contact = ChatId::User(2);
        let stranger = ChatId::Channel(3);
        let answer = FoundAnswer {
            // Not promised unique: a repeat is shown once.
            my_results: vec![own, contact, own],
            // An own public chat again, and one the Account isn't in.
            results: vec![stranger, own],
            left: vec![stranger],
            peers: vec![
                peer(own, "Own", Some(10)),
                peer(contact, "Contact", Some(20)),
                peer(stranger, "Stranger", Some(30)),
            ],
        };
        let found = assemble(answer, &unknown, 10, false);
        assert_eq!(
            ids(&found),
            [
                ChatRef::new(own, Some(10)).to_string(),
                ChatRef::new(contact, Some(20)).to_string(),
            ]
        );
        assert_eq!(found.chats[1].title, "Contact");
        assert_eq!(found.chats[1].kind, ChatKind::Private);
    }

    #[test]
    fn public_adds_global_matches_after_own_ones_marked_when_not_joined() {
        let own = ChatId::Channel(1);
        let contact = ChatId::User(2);
        let stranger = ChatId::Channel(3);
        let bot = ChatId::User(4);
        let answer = || FoundAnswer {
            my_results: vec![own, contact],
            results: vec![stranger, own, bot],
            left: vec![stranger],
            peers: vec![
                peer(own, "Own", Some(10)),
                peer(contact, "Contact", Some(20)),
                peer(stranger, "Stranger", Some(30)),
                peer(bot, "Bot", Some(40)),
            ],
        };
        let found = assemble(answer(), &unknown, 10, true);
        assert_eq!(
            ids(&found),
            [
                ChatRef::new(own, Some(10)).to_string(),
                ChatRef::new(contact, Some(20)).to_string(),
                ChatRef::new(stranger, Some(30)).to_string(),
                ChatRef::new(bot, Some(40)).to_string(),
            ]
        );
        let joined: Vec<bool> = found.chats.iter().map(|c| c.joined).collect();
        assert_eq!(joined, [true, true, false, true]);
        // Own ones first, within the limit.
        assert_eq!(ids(&assemble(answer(), &unknown, 2, true)).len(), 2);
        assert!(
            assemble(answer(), &unknown, 2, true)
                .chats
                .iter()
                .all(|c| c.joined)
        );
        // Without it, unchanged: an own match Telegram describes as left
        // (a channel the Account was banned from) reads as before.
        assert_eq!(ids(&assemble(answer(), &unknown, 10, false)).len(), 2);
        let banned = FoundAnswer {
            left: vec![own, stranger],
            ..answer()
        };
        assert!(
            assemble(banned, &unknown, 10, false)
                .chats
                .iter()
                .all(|c| c.joined)
        );
    }

    #[test]
    fn ids_carry_the_hash_telegram_sent_and_never_an_invented_one() {
        let min = ChatId::User(5);
        let ghost = ChatId::Channel(6);
        let group = ChatId::Chat(7);
        let answer = FoundAnswer {
            left: Vec::new(),
            my_results: vec![min, ghost, group],
            results: Vec::new(),
            peers: vec![peer(min, "Min", None), peer(group, "Group", None)],
        };
        let found = assemble(answer, &unknown, 10, false);
        assert_eq!(ids(&found), ["user:5", "channel:6", "chat:7"]);
        assert_eq!(
            (found.chats[1].title.as_str(), found.chats[1].kind),
            ("Unknown chat", ChatKind::Channel),
            "Telegram didn't describe it"
        );
    }

    #[test]
    fn the_answer_is_cut_to_limit_after_repeats_are_dropped() {
        let chats: Vec<ChatId> = (1..=8).map(ChatId::User).collect();
        let answer = FoundAnswer {
            left: Vec::new(),
            my_results: [chats[0], chats[0]]
                .into_iter()
                .chain(chats.iter().copied())
                .collect(),
            results: Vec::new(),
            peers: Vec::new(),
        };
        assert_eq!(
            ids(&assemble(answer, &unknown, 3, false)),
            ["user:1", "user:2", "user:3"]
        );
    }

    #[test]
    fn telegram_is_asked_for_more_than_the_caller_wants() {
        let mut sent = Vec::new();
        let found = now(find_chats("alice", 2, false, &unknown, |request| {
            sent.push(request);
            std::future::ready(Ok(FoundAnswer {
                left: Vec::new(),
                my_results: (1..=5).map(ChatId::User).collect(),
                ..FoundAnswer::default()
            }))
        }))
        .unwrap();
        assert_eq!(found.chats.len(), 2);
        assert_eq!(
            sent,
            [FindRequest {
                q: "alice".into(),
                limit: TELEGRAM_LIMIT
            }]
        );
        for limit in [0, 51] {
            let result = now(find_chats("alice", limit, false, &unknown, |_| async {
                unreachable!("nothing is asked of Telegram")
            }));
            assert!(matches!(result, Err(TgError::InvalidInput(_))));
        }
    }

    #[test]
    fn queries_are_words_a_whole_username_or_links() {
        let words = |w: &str| Ok(Wanted::Words(w.into()));
        let user = |w: &str| Ok(Wanted::Username(w.into()));
        let link = |chat: LinkChat, topic, message_id| {
            Ok(Wanted::Link {
                chat,
                topic,
                message_id,
            })
        };
        let name = |n: &str| LinkChat::Username(n.into());
        for (query, wanted) in [
            ("acc", words("acc")),
            ("Alice Smith", words("Alice Smith")),
            ("@acc", words("acc")),
            ("@ alice_s ", user("alice_s")),
            ("@durov", user("durov")),
            ("@1abc", words("1abc")),
            ("t.me", words("t.me")),
            ("t.me/durov", link(name("durov"), None, None)),
            ("https://t.me/durov/", link(name("durov"), None, None)),
            ("HTTPS://T.ME/Durov", link(name("Durov"), None, None)),
            (
                "http://www.telegram.me/durov/42",
                link(name("durov"), None, Some(42)),
            ),
            (
                "telegram.dog/durov/42?single",
                link(name("durov"), None, Some(42)),
            ),
            ("t.me/s/durov/42", link(name("durov"), None, Some(42))),
            (
                "t.me/forum_x/7/42#x",
                link(name("forum_x"), Some(7), Some(42)),
            ),
            (
                "t.me/c/1234567890",
                link(LinkChat::Channel(1234567890), None, None),
            ),
            (
                "t.me/c/1234567890/5",
                link(LinkChat::Channel(1234567890), None, Some(5)),
            ),
            (
                "https://t.me/c/1234567890/3/5?thread=3",
                link(LinkChat::Channel(1234567890), Some(3), Some(5)),
            ),
            ("t.me/+AbC-d_9", Ok(Wanted::Invite("AbC-d_9".into()))),
            ("t.me/joinchat/AbCd", Ok(Wanted::Invite("AbCd".into()))),
        ] {
            assert_eq!(
                parse(query).map_err(|e| e.to_string()),
                wanted.map_err(|e: TgError| e.to_string()),
                "{query}"
            );
        }
        for bad in [
            "t.me/",
            "t.me/ab",
            "t.me/addstickers/Animals",
            "t.me/share/url?url=x",
            "t.me/proxy?server=x",
            "t.me/+79001234567",
            "t.me/+",
            "t.me/+abc/1",
            "t.me/joinchat/",
            "t.me/joinchat/a%20b",
            "t.me/c/abc/1",
            "t.me/c/-5/1",
            "t.me/durov/0",
            "t.me/durov/x",
            "t.me/durov/1/2/3",
            "t.me/durov/99999999999",
        ] {
            assert!(
                matches!(parse(bad), Err(TgError::InvalidInput(_))),
                "{bad}: {:?}",
                parse(bad)
            );
        }
    }

    /// A [`FindSource`] answering from fixed data, counting its calls.
    #[derive(Default)]
    struct Source {
        mine: Vec<RawPeer>,
        public: Vec<RawPeer>,
        own_channels: Vec<RawPeer>,
        invite: Option<RawInvite>,
        resolve_fails: bool,
        calls: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl FindSource for Source {
        async fn contacts_search(&self, request: FindRequest) -> Result<FoundAnswer, TgError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("search {}", request.q));
            let q = request.q.to_lowercase();
            let mine: Vec<&RawPeer> = self
                .mine
                .iter()
                .filter(|p| {
                    p.title.to_lowercase().starts_with(&q)
                        || p.username.as_deref().is_some_and(|u| u.starts_with(&q))
                })
                .collect();
            Ok(FoundAnswer {
                left: Vec::new(),
                my_results: mine.iter().map(|p| p.id).collect(),
                results: Vec::new(),
                peers: mine.into_iter().cloned().collect(),
            })
        }

        async fn resolve_username(&self, name: &str) -> Result<Option<Resolved>, TgError> {
            self.calls.lock().unwrap().push(format!("resolve {name}"));
            if self.resolve_fails {
                return Err(TgError::FloodWait {
                    seconds: 9000,
                    class: crate::limits::MethodClass::Resolve,
                });
            }
            let named = |p: &&RawPeer| p.username.as_deref() == Some(name);
            Ok(self
                .mine
                .iter()
                .find(named)
                .map(|p| (p, true))
                .or_else(|| self.public.iter().find(named).map(|p| (p, false)))
                .map(|(peer, joined)| Resolved {
                    peer: peer.clone(),
                    joined,
                }))
        }

        async fn own_channel(&self, id: i64) -> Result<Resolved, TgError> {
            self.calls.lock().unwrap().push(format!("channel {id}"));
            self.own_channels
                .iter()
                .find(|p| p.id == ChatId::Channel(id))
                .map(|peer| Resolved {
                    peer: peer.clone(),
                    joined: true,
                })
                .ok_or_else(|| TgError::InvalidInput("not yours".into()))
        }

        async fn check_invite(&self, hash: &str) -> Result<RawInvite, TgError> {
            self.calls.lock().unwrap().push(format!("invite {hash}"));
            self.invite
                .clone()
                .ok_or_else(|| TgError::InvalidInput("expired".into()))
        }
    }

    fn named(id: ChatId, title: &str, username: &str, hash: i64) -> RawPeer {
        RawPeer {
            username: Some(username.into()),
            ..peer(id, title, Some(hash))
        }
    }

    fn calls(source: &Source) -> Vec<String> {
        source.calls.lock().unwrap().clone()
    }

    #[test]
    fn a_whole_username_resolves_only_when_no_own_chat_has_it() {
        let news = ChatId::Channel(9);
        let source = Source {
            mine: vec![named(ChatId::User(1), "Alice", "alice_s", 10)],
            public: vec![named(news, "Daily News", "daily_news", 90)],
            ..Source::default()
        };
        let found = now(find("@alice_s", 10, false, &unknown, &source)).unwrap();
        assert_eq!(
            ids(&found),
            [ChatRef::new(ChatId::User(1), Some(10)).to_string()]
        );
        assert_eq!(
            calls(&source),
            ["search alice_s"],
            "an own match: no resolve"
        );

        let found = now(find("@daily_news", 10, false, &unknown, &source)).unwrap();
        assert_eq!(ids(&found), [ChatRef::new(news, Some(90)).to_string()]);
        assert!(!found.chats[0].joined);
        assert_eq!(found.chats[0].username.as_deref(), Some("daily_news"));
        assert_eq!(
            calls(&source)[1..],
            ["search daily_news", "resolve daily_news"]
        );

        // Nobody has it: the search's answer, empty.
        let found = now(find("@nobody_here", 10, false, &unknown, &source)).unwrap();
        assert!(found.chats.is_empty());
        // Words never resolve.
        now(find("daily_news", 10, false, &unknown, &source)).unwrap();
        assert_eq!(calls(&source).last().unwrap(), "search daily_news");
    }

    #[test]
    fn a_resolve_flood_is_always_the_answer_and_words_still_search() {
        let source = Source {
            mine: vec![named(ChatId::User(1), "Alice", "alice_s", 10)],
            resolve_fails: true,
            ..Source::default()
        };
        // An own exact @username needs no resolving.
        assert_eq!(
            now(find("@alice_s", 10, false, &unknown, &source))
                .unwrap()
                .chats
                .len(),
            1
        );
        // `@alice` found something, but the flood still says how long.
        assert!(matches!(
            now(find("@alice", 10, false, &unknown, &source)),
            Err(TgError::FloodWait { seconds: 9000, .. })
        ));
        assert_eq!(
            now(find("alice", 10, false, &unknown, &source))
                .unwrap()
                .chats
                .len(),
            1
        );
        assert!(matches!(
            now(find("@nobody_here", 10, false, &unknown, &source)),
            Err(TgError::FloodWait { seconds: 9000, .. })
        ));
        assert!(matches!(
            now(find("t.me/alice_s", 10, false, &unknown, &source)),
            Err(TgError::FloodWait { seconds: 9000, .. })
        ));
    }

    #[test]
    fn links_resolve_their_chat_and_carry_the_message() {
        let news = ChatId::Channel(9);
        let forum = ChatId::Channel(77);
        let source = Source {
            public: vec![named(news, "Daily News", "daily_news", 90)],
            own_channels: vec![peer(forum, "Forum", Some(70))],
            ..Source::default()
        };
        let found = now(find(
            "https://t.me/daily_news/123",
            10,
            false,
            &unknown,
            &source,
        ))
        .unwrap();
        assert_eq!(found.chats.len(), 1);
        let chat = &found.chats[0];
        assert_eq!(chat.id, ChatRef::new(news, Some(90)).to_string());
        assert_eq!(
            (chat.message_id, chat.topic, chat.joined),
            (Some(123), None, false)
        );
        assert_eq!(calls(&source), ["resolve daily_news"], "no search");

        let found = now(find("t.me/c/77/5/12", 10, false, &unknown, &source)).unwrap();
        let chat = &found.chats[0];
        assert_eq!(chat.id, ChatRef::new(forum, Some(70)).to_string());
        assert_eq!(
            (chat.message_id, chat.topic, chat.joined),
            (Some(12), Some(5), true)
        );

        let err = now(find("t.me/nobody_here", 10, false, &unknown, &source)).unwrap_err();
        assert!(err.to_string().contains("@nobody_here"), "{err}");
        assert!(matches!(
            now(find("t.me/c/5/1", 10, false, &unknown, &source)),
            Err(TgError::InvalidInput(_))
        ));
    }

    #[test]
    fn invite_links_are_previewed() {
        let preview = InvitePreview {
            title: "Secret Club".into(),
            kind: ChatKind::Supergroup,
            member_count: Some(12),
            joined: false,
            about: Some("members only".into()),
        };
        let source = Source {
            invite: Some(RawInvite::Preview(preview.clone())),
            ..Source::default()
        };
        let found = now(find("t.me/+AbCd", 10, false, &unknown, &source)).unwrap();
        assert_eq!(found.chats, []);
        assert_eq!(found.invite, Some(preview));
        assert_eq!(calls(&source), ["invite AbCd"]);

        let club = ChatId::Channel(5);
        let source = Source {
            invite: Some(RawInvite::Already(Resolved {
                peer: peer(club, "Club", Some(50)),
                joined: true,
            })),
            ..Source::default()
        };
        let found = now(find("t.me/joinchat/AbCd", 10, false, &unknown, &source)).unwrap();
        assert_eq!(ids(&found), [ChatRef::new(club, Some(50)).to_string()]);
        let invite = found.invite.unwrap();
        assert!(invite.joined);
        assert_eq!(invite.title, "Club");
    }
}
