//! Waiting for newer messages in one Chat (#175, research:
//! `docs/research/waiting-for-a-reply.md`), independent of grammers/TL.
//!
//! get_messages `after_id` with `wait` is a bounded long poll. History is
//! the source of truth: [`wait_newer`] re-reads `after_id` (through the
//! Account's limiter, like any read) and returns as soon as a page holds a
//! message the Account didn't send. What Telegram pushes is only a hint of
//! when to read again: each Live client's update forwarder publishes, into a
//! small bounded [`MessageFeed`], the Chat, id and direction of each new
//! message (never its text), a [`Pushed::Gap`] when pushes may have been
//! missed (the connection closed, an update couldn't be decoded), and
//! [`Pushed::Gone`] when the Live client is removed. A missed push costs
//! latency, never correctness: the waiter also re-reads every
//! [`RECHECK_EVERY`] and once at the deadline.
//!
//! A Live client serves one Grant, so its feed also bounds that Grant's
//! concurrent waits ([`MAX_WAITERS`]): one more is refused, never queued.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use tokio::{sync::broadcast, time::Instant};

use super::{
    TgError,
    chats::ChatId,
    messages::{MessagePage, SERVICE_TEXT},
};

/// The longest `wait`, in seconds: below kamal-proxy's 30 s response-header
/// timeout, which a stateless request that sends nothing would hit.
pub const MAX_WAIT_S: u32 = 25;

/// How often a waiter reads again without a hint.
pub const RECHECK_EVERY: Duration = Duration::from_secs(10);

/// Concurrent waits per Grant.
pub const MAX_WAITERS: usize = 4;

/// Hints kept for a waiter that is behind; a waiter that lags reads again,
/// so a few are plenty.
const FEED_CAPACITY: usize = 64;

/// What a Live client's update forwarder saw: ids only, never text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    /// A new message in `chat`; `outgoing` when the Account sent it.
    Message {
        chat: ChatId,
        id: i32,
        outgoing: bool,
    },
    /// Pushes may have been missed: the connection closed, Telegram said
    /// there were too many updates, or an update couldn't be decoded.
    Gap,
    /// The Live client was removed (revocation, `/forget`, shutdown).
    Gone,
}

/// A Live client's feed of [`Pushed`] hints, and its count of waiters.
/// Clones share both.
#[derive(Debug, Clone)]
pub struct MessageFeed {
    hints: broadcast::Sender<Pushed>,
    waiters: Arc<AtomicUsize>,
}

impl Default for MessageFeed {
    fn default() -> Self {
        Self {
            hints: broadcast::channel(FEED_CAPACITY).0,
            waiters: Arc::default(),
        }
    }
}

impl MessageFeed {
    /// Pass a hint on to every waiter; nobody waiting is fine.
    pub fn publish(&self, pushed: Pushed) {
        let _ = self.hints.send(pushed);
    }

    /// The Live client is gone: every waiter stops.
    pub fn close(&self) {
        self.publish(Pushed::Gone);
    }

    /// Every hint from now on, without taking a waiter's place.
    #[cfg(test)]
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Pushed> {
        self.hints.subscribe()
    }

    /// How many wait now.
    pub fn waiting(&self) -> usize {
        self.waiters.load(Ordering::SeqCst)
    }

    /// A place among this Grant's waiters, subscribed from now on, or an
    /// error when [`MAX_WAITERS`] are already waiting.
    pub fn watch(&self) -> Result<Watch, TgError> {
        // A plain compare-and-swap loop: `fetch_update` is deprecated on
        // newer toolchains.
        let mut n = self.waiters.load(Ordering::SeqCst);
        loop {
            if n >= MAX_WAITERS {
                return Err(TgError::InvalidInput(format!(
                    "this connection already has {MAX_WAITERS} get_messages calls waiting: \
                     let one of them end, or call without wait"
                )));
            }
            match self
                .waiters
                .compare_exchange(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(now) => n = now,
            }
        }
        Ok(Watch {
            hints: self.hints.subscribe(),
            waiters: self.waiters.clone(),
        })
    }
}

/// One waiter's subscription to a [`MessageFeed`]; leaving frees its place.
#[derive(Debug)]
pub struct Watch {
    hints: broadcast::Receiver<Pushed>,
    waiters: Arc<AtomicUsize>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.waiters.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Why a waiter reads again.
enum Wake {
    /// A hint for its Chat, or a gap.
    Hint,
    /// [`RECHECK_EVERY`] passed, or the deadline came.
    Tick,
    Gone,
}

impl Watch {
    /// The next hint that could mean a new message from the other side of
    /// `chat`; anything else is skipped.
    async fn next_hint(&mut self, chat: ChatId) -> Wake {
        loop {
            match self.hints.recv().await {
                Ok(Pushed::Message {
                    chat: at,
                    outgoing: false,
                    ..
                }) if at == chat => return Wake::Hint,
                Ok(Pushed::Message { .. }) => {}
                // Behind: whatever was dropped may have been for this Chat.
                Ok(Pushed::Gap) | Err(broadcast::error::RecvError::Lagged(_)) => {
                    return Wake::Hint;
                }
                Ok(Pushed::Gone) | Err(broadcast::error::RecvError::Closed) => return Wake::Gone,
            }
        }
    }
}

/// A page of newer messages, and how long it took.
#[derive(Debug)]
pub struct Waited {
    pub page: MessagePage,
    pub waited: Duration,
}

/// Whether a page answers a wait: it has a message the other side wrote.
/// The Account's own messages don't count, nor service messages (someone
/// joined, a message was pinned); they come with the page once a real
/// reply ends the wait.
fn answered(page: &MessagePage) -> bool {
    page.messages
        .iter()
        .any(|m| !m.outgoing && m.text != SERVICE_TEXT)
}

/// What a wait ended by the Live client's removal says.
pub const GONE: &str = "the connection to Telegram closed while waiting (the server is \
                        restarting, or the connection was revoked): nothing was missed; call \
                        again with the same after_id";

/// Read newer messages of `chat` with `read` (one `after_id` page) until one
/// holds a message the Account didn't send, or `wait` runs out; then the
/// last page read, which may be empty or hold only the Account's own.
///
/// `watch` must be subscribed before the call, so nothing pushed between
/// the first read and the first sleep is missed. Reads: one at once, one
/// per matching hint, one every [`RECHECK_EVERY`] without one, and one at
/// the deadline. `progress` is told the time waited every
/// [`RECHECK_EVERY`], however many hints came. An error from a read (a
/// `FLOOD_WAIT` included) ends the wait as it is.
pub async fn wait_newer<R, F, P, PF>(
    mut watch: Watch,
    chat: ChatId,
    wait: Duration,
    mut read: R,
    mut progress: P,
) -> Result<Waited, TgError>
where
    R: FnMut() -> F,
    F: Future<Output = Result<MessagePage, TgError>>,
    P: FnMut(Duration) -> PF,
    PF: Future<Output = ()>,
{
    let start = Instant::now();
    let deadline = start + wait;
    let mut page = read().await?;
    let mut last_read = Instant::now();
    let mut next_progress = start + RECHECK_EVERY;
    while !answered(&page) && last_read < deadline {
        let recheck = (last_read + RECHECK_EVERY).min(deadline);
        let wake = tokio::select! {
            () = tokio::time::sleep_until(recheck) => Wake::Tick,
            wake = watch.next_hint(chat) => wake,
        };
        if let Wake::Gone = wake {
            return Err(TgError::Upstream(GONE.into()));
        }
        let now = Instant::now();
        if now >= next_progress && now < deadline {
            progress(start.elapsed()).await;
            next_progress += RECHECK_EVERY;
        }
        page = read().await?;
        last_read = Instant::now();
    }
    Ok(Waited {
        page,
        waited: start.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::tg::messages::ChatMessage;

    const CHAT: ChatId = ChatId::User(7);

    fn message(id: i32, outgoing: bool) -> ChatMessage {
        with_text(id, outgoing, "")
    }

    fn with_text(id: i32, outgoing: bool, text: &str) -> ChatMessage {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "date": "2026-12-17T00:00:00Z",
            "text": text,
            "outgoing": outgoing,
        }))
        .unwrap()
    }

    fn page(messages: Vec<ChatMessage>) -> MessagePage {
        MessagePage {
            chat_id: CHAT.to_string(),
            messages,
            next_before_id: None,
            next_after_id: None,
            continues_in: None,
            broken_at: None,
            topics: None,
            comments_of: None,
            audience: None,
        }
    }

    /// A Chat whose history is `history`, newest last, read as `after_id`
    /// pages are; counts the reads.
    #[derive(Clone, Default)]
    struct History(Arc<Mutex<(Vec<ChatMessage>, usize)>>);

    impl History {
        fn arrive(&self, id: i32, outgoing: bool) {
            self.0.lock().unwrap().0.push(message(id, outgoing));
        }

        fn reads(&self) -> usize {
            self.0.lock().unwrap().1
        }

        fn read(&self) -> impl Future<Output = Result<MessagePage, TgError>> + use<> {
            let mut state = self.0.lock().unwrap();
            state.1 += 1;
            let newest_first = state.0.iter().rev().cloned().collect();
            std::future::ready(Ok(page(newest_first)))
        }
    }

    async fn wait(feed: &MessageFeed, history: &History, seconds: u64) -> Result<Waited, TgError> {
        wait_newer(
            feed.watch().unwrap(),
            CHAT,
            Duration::from_secs(seconds),
            || history.read(),
            |_| std::future::ready(()),
        )
        .await
    }

    fn hint(chat: ChatId, id: i32, outgoing: bool) -> Pushed {
        Pushed::Message { chat, id, outgoing }
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_already_there_returns_at_once_after_one_read() {
        let (feed, history) = (MessageFeed::default(), History::default());
        history.arrive(11, false);
        let waited = wait(&feed, &history, 20).await.unwrap();
        assert_eq!(waited.page.messages.len(), 1);
        assert_eq!(waited.waited, Duration::ZERO);
        assert_eq!(history.reads(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_hint_for_the_chat_wakes_the_waiter_and_one_read_finds_the_reply() {
        let (feed, history) = (MessageFeed::default(), History::default());
        let pusher = {
            let (feed, history) = (feed.clone(), history.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(3)).await;
                // Another chat's message, and the Account's own: no read.
                feed.publish(hint(ChatId::User(8), 50, false));
                history.arrive(11, true);
                feed.publish(hint(CHAT, 11, true));
                tokio::time::sleep(Duration::from_secs(1)).await;
                history.arrive(12, false);
                feed.publish(hint(CHAT, 12, false));
            })
        };
        let waited = wait(&feed, &history, 20).await.unwrap();
        pusher.await.unwrap();
        let ids: Vec<i32> = waited.page.messages.iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            [12, 11],
            "the reply and the Account's own, newest first"
        );
        assert_eq!(waited.waited, Duration::from_secs(4));
        assert_eq!(history.reads(), 2, "the first read and one for the hint");
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_message_from_the_other_side_is_no_answer() {
        let (feed, history) = (MessageFeed::default(), History::default());
        history
            .0
            .lock()
            .unwrap()
            .0
            .push(with_text(11, false, SERVICE_TEXT));
        let waited = wait(&feed, &history, 25).await.unwrap();
        assert_eq!(waited.waited, Duration::from_secs(25), "waited to the end");
        assert_eq!(waited.page.messages.len(), 1, "then returned it");
    }

    #[tokio::test(start_paused = true)]
    async fn a_missed_push_is_caught_by_the_recheck() {
        let (feed, history) = (MessageFeed::default(), History::default());
        let arrival = {
            let history = history.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                history.arrive(11, false);
            })
        };
        let waited = wait(&feed, &history, 25).await.unwrap();
        arrival.await.unwrap();
        assert_eq!(waited.page.messages.len(), 1);
        assert_eq!(waited.waited, RECHECK_EVERY);
        assert_eq!(history.reads(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_deadline_returns_what_there_is_after_a_last_read() {
        let (feed, history) = (MessageFeed::default(), History::default());
        history.arrive(11, true);
        let mut told = Vec::new();
        let waited = wait_newer(
            feed.watch().unwrap(),
            CHAT,
            Duration::from_secs(25),
            || history.read(),
            |at| {
                told.push(at);
                std::future::ready(())
            },
        )
        .await
        .unwrap();
        assert_eq!(waited.waited, Duration::from_secs(25));
        assert_eq!(waited.page.messages.len(), 1, "only the Account's own");
        // At once, at 10 s, at 20 s, at the deadline.
        assert_eq!(history.reads(), 4);
        assert_eq!(told, [Duration::from_secs(10), Duration::from_secs(20)]);
    }

    #[tokio::test(start_paused = true)]
    async fn progress_comes_every_ten_seconds_however_many_hints_come() {
        let (feed, history) = (MessageFeed::default(), History::default());
        let pusher = {
            let feed = feed.clone();
            tokio::spawn(async move {
                for _ in 0..8 {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    feed.publish(Pushed::Gap);
                }
            })
        };
        let mut told = Vec::new();
        wait_newer(
            feed.watch().unwrap(),
            CHAT,
            Duration::from_secs(25),
            || history.read(),
            |at| {
                told.push(at);
                std::future::ready(())
            },
        )
        .await
        .unwrap();
        pusher.await.unwrap();
        assert_eq!(told, [Duration::from_secs(12), Duration::from_secs(21)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gap_reads_again_and_the_client_going_away_ends_the_wait() {
        let (feed, history) = (MessageFeed::default(), History::default());
        let pusher = {
            let feed = feed.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                feed.publish(Pushed::Gap);
                tokio::time::sleep(Duration::from_secs(1)).await;
                feed.close();
            })
        };
        let err = wait(&feed, &history, 20).await.unwrap_err();
        pusher.await.unwrap();
        assert!(err.to_string().contains("closed while waiting"), "{err}");
        assert_eq!(history.reads(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_error_ends_the_wait_as_it_is() {
        let feed = MessageFeed::default();
        let err = wait_newer(
            feed.watch().unwrap(),
            CHAT,
            Duration::from_secs(20),
            || {
                std::future::ready(Err(TgError::FloodWait {
                    seconds: 30,
                    class: crate::limits::MethodClass::Default,
                }))
            },
            |_| std::future::ready(()),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, TgError::FloodWait { seconds: 30, .. }));
    }

    #[test]
    fn a_grant_waits_at_most_four_times_at_once() {
        let feed = MessageFeed::default();
        let watches: Vec<Watch> = (0..MAX_WAITERS).map(|_| feed.watch().unwrap()).collect();
        let err = feed.watch().unwrap_err();
        assert!(err.to_string().contains("already has 4"), "{err}");
        drop(watches);
        assert!(feed.watch().is_ok(), "a place frees when a wait ends");
    }
}
