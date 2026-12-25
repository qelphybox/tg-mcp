//! Connect links (#219): one-time links to the page where the user pastes a
//! bot's CLI token, made by `connect_bot` (or by a dead token's answer).
//!
//! Like Media links, they live in memory only, keyed by the SHA-256 of their
//! secret, and are gone on restart. The page has no OAuth Token, so a link
//! holds what storing the token needs: the Grant's Session key (ADR-0003),
//! for [`CONNECT_LINK_TTL`]. At most [`MAX_OPEN_LINKS_PER_GRANT`] per Grant;
//! one successful paste uses a link up; revoking the Grant drops its links.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::sessions::{GrantId, SessionKey};

/// How long a Connect link works: the user goes to @BotFather first.
pub const CONNECT_LINK_TTL: Duration = Duration::from_secs(15 * 60);
/// Connect links one Grant may have open at once.
pub const MAX_OPEN_LINKS_PER_GRANT: usize = 3;

/// A Connect link as a tool hands it out.
#[derive(Debug, Clone)]
pub struct ConnectLink {
    pub url: String,
    /// When it stops working (UTC, RFC 3339).
    pub expires_at: String,
}

/// No room for another Connect link for this Grant.
#[derive(Debug, thiserror::Error)]
#[error(
    "{MAX_OPEN_LINKS_PER_GRANT} connect links are open for this connection already; each \
     expires 15 minutes after it was made, or when the user pastes a token through it"
)]
pub struct TooManyConnectLinks;

struct Entry {
    grant_id: GrantId,
    key: SessionKey,
    /// The bot a replace link is for.
    replacing: Option<i64>,
    expires: Instant,
    /// A paste through it is being checked.
    busy: bool,
}

/// What a live link is for, as its page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkView {
    pub grant_id: GrantId,
    pub replacing: Option<i64>,
    pub expires_at: String,
}

/// A link taken for one paste. Dropped without [`Lease::used`], the link is
/// free again.
pub struct Lease<'a> {
    links: &'a ConnectLinks,
    hash: [u8; 32],
    pub grant_id: GrantId,
    pub key: SessionKey,
    pub replacing: Option<i64>,
    done: bool,
}

impl Lease<'_> {
    /// The paste stored a token: the link is used up.
    pub fn used(mut self) {
        self.links.entries().remove(&self.hash);
        self.done = true;
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if !self.done
            && let Some(entry) = self.links.entries().get_mut(&self.hash)
        {
            entry.busy = false;
        }
    }
}

/// What taking a link for a paste found.
pub enum Taken<'a> {
    Ready(Lease<'a>),
    /// Another paste through it is being checked right now.
    Busy,
    /// Unknown, expired or used up.
    Gone,
}

pub struct ConnectLinks {
    /// `scheme://host[:port]` of the public URL, no trailing slash.
    base_url: String,
    entries: Mutex<HashMap<[u8; 32], Entry>>,
}

impl ConnectLinks {
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            entries: Mutex::default(),
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<[u8; 32], Entry>> {
        self.entries.lock().expect("connect links lock")
    }

    /// A new link for the Grant: to connect a bot, or to replace the token
    /// of bot `replacing`.
    pub fn issue(
        &self,
        grant_id: &GrantId,
        key: &SessionKey,
        replacing: Option<i64>,
    ) -> Result<ConnectLink, TooManyConnectLinks> {
        let now = Instant::now();
        let mut entries = self.entries();
        entries.retain(|_, e| e.expires > now);
        if entries.values().filter(|e| &e.grant_id == grant_id).count() >= MAX_OPEN_LINKS_PER_GRANT
        {
            return Err(TooManyConnectLinks);
        }
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).expect("OS randomness");
        let link = URL_SAFE_NO_PAD.encode(secret);
        entries.insert(
            hash(&link),
            Entry {
                grant_id: grant_id.clone(),
                key: key.clone(),
                replacing,
                expires: now + CONNECT_LINK_TTL,
                busy: false,
            },
        );
        tracing::info!(grant_id = %grant_id, replacing, "connect link issued");
        Ok(ConnectLink {
            url: format!("{}/bots/connect/{link}", self.base_url),
            expires_at: crate::links::expires_at(SystemTime::now() + CONNECT_LINK_TTL),
        })
    }

    /// What a live link is for; `None` if unknown, expired or used up.
    pub fn view(&self, link: &str) -> Option<LinkView> {
        let now = Instant::now();
        let entries = self.entries();
        let entry = entries.get(&hash(link)).filter(|e| e.expires > now)?;
        Some(LinkView {
            grant_id: entry.grant_id.clone(),
            replacing: entry.replacing,
            expires_at: crate::links::expires_at(
                SystemTime::now() + entry.expires.saturating_duration_since(now),
            ),
        })
    }

    /// Take a link for one paste.
    pub fn take(&self, link: &str) -> Taken<'_> {
        let hash = hash(link);
        let mut entries = self.entries();
        let Some(entry) = entries.get_mut(&hash) else {
            return Taken::Gone;
        };
        if entry.expires <= Instant::now() {
            entries.remove(&hash);
            return Taken::Gone;
        }
        if entry.busy {
            return Taken::Busy;
        }
        entry.busy = true;
        Taken::Ready(Lease {
            links: self,
            hash,
            grant_id: entry.grant_id.clone(),
            key: entry.key.clone(),
            replacing: entry.replacing,
            done: false,
        })
    }

    /// Drop every link of a Grant, and with them its Session key. Returns how many.
    pub fn revoke_grant(&self, grant_id: &GrantId) -> usize {
        let mut entries = self.entries();
        let before = entries.len();
        entries.retain(|_, e| &e.grant_id != grant_id);
        before - entries.len()
    }

    /// Drop the Grant's replace links for a bot it forgot.
    pub fn forget_bot(&self, grant_id: &GrantId, bot_id: i64) -> usize {
        let mut entries = self.entries();
        let before = entries.len();
        entries.retain(|_, e| !(&e.grant_id == grant_id && e.replacing == Some(bot_id)));
        before - entries.len()
    }

    /// Drop expired links. Returns how many.
    pub fn sweep(&self) -> usize {
        let now = Instant::now();
        let mut entries = self.entries();
        let before = entries.len();
        entries.retain(|_, e| e.expires > now);
        before - entries.len()
    }

    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn hash(link: &str) -> [u8; 32] {
    Sha256::digest(link.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant_key() -> (GrantId, SessionKey) {
        (GrantId::from("g1".to_string()), SessionKey::random())
    }

    fn secret(link: &ConnectLink) -> &str {
        link.url.rsplit('/').next().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn three_per_grant_fifteen_minutes_used_up_by_one_paste() {
        let (grant, key) = grant_key();
        let links = ConnectLinks::new("https://tg.example.com/");
        let first = links.issue(&grant, &key, None).unwrap();
        assert!(
            first
                .url
                .starts_with("https://tg.example.com/bots/connect/")
        );
        links.issue(&grant, &key, Some(5)).unwrap();
        links.issue(&grant, &key, None).unwrap();
        assert!(links.issue(&grant, &key, None).is_err());

        // A paste that failed leaves the link usable; one that stored, used up.
        let Taken::Ready(lease) = links.take(secret(&first)) else {
            panic!("a fresh link is ready")
        };
        assert!(matches!(links.take(secret(&first)), Taken::Busy));
        drop(lease);
        let Taken::Ready(lease) = links.take(secret(&first)) else {
            panic!("free again")
        };
        lease.used();
        assert!(matches!(links.take(secret(&first)), Taken::Gone));
        assert!(links.view(secret(&first)).is_none());

        let late = links.issue(&grant, &key, None).unwrap();
        assert!(links.view(secret(&late)).is_some());
        tokio::time::advance(CONNECT_LINK_TTL).await;
        assert!(links.view(secret(&late)).is_none());
        assert!(matches!(links.take(secret(&late)), Taken::Gone));
        assert!(
            links.issue(&grant, &key, None).is_ok(),
            "expired ones don't count"
        );
    }

    #[tokio::test]
    async fn revoking_the_grant_or_forgetting_the_bot_drops_its_links() {
        let (grant, key) = grant_key();
        let links = ConnectLinks::new("http://x");
        let replace = links.issue(&grant, &key, Some(9)).unwrap();
        let new = links.issue(&grant, &key, None).unwrap();
        assert_eq!(links.forget_bot(&grant, 9), 1);
        assert!(links.view(secret(&replace)).is_none());
        assert_eq!(links.view(secret(&new)).unwrap().replacing, None);
        assert_eq!(links.revoke_grant(&grant), 1);
        assert!(links.is_empty());
    }
}
