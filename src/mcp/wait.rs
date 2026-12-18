//! get_messages `wait` (#175): wait inside one call for a newer message from
//! the other side ([`crate::tg::wait`]), ended early by the client's
//! cancellation, with `notifications/progress` at each recheck when the
//! request carries a `progressToken`. Logs carry ids and counts only.

use std::time::Duration;

use rmcp::{
    RoleServer,
    model::{ProgressNotificationParam, ProgressToken},
    schemars,
    service::{Peer, RequestContext},
};
use serde::Serialize;

use crate::tg::{
    Telegram, TgError,
    chats::ChatRef,
    messages::{HistoryQuery, MessagePage},
    wait::{self, MAX_WAIT_S},
};

/// get_messages' answer: a page, and with `wait` how long it waited.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MessagesAnswer {
    #[serde(flatten)]
    pub page: MessagePage,
    /// Only with `wait`: the seconds waited before this page (0: it was
    /// there at once). An empty page then has `next_after_id` = the
    /// `after_id` given: call again with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited: Option<u32>,
}

/// How much longer than `wait` a call may take (a slow last read, a slow
/// client): together under the proxy's 30 s.
const OVERRUN: Duration = Duration::from_secs(4);

/// What a wait cut at `wait` + [`OVERRUN`] says.
const SLOW: &str = "Telegram was too slow to answer while waiting: nothing was missed; call \
                    again with the same after_id";

/// How long one progress notification may take before it is skipped.
const PROGRESS_SEND: Duration = Duration::from_secs(1);

/// What `wait` must be, given whether `after_id` is.
pub fn check(wait: Option<u32>, after_id: bool) -> Result<Option<Duration>, String> {
    let Some(seconds) = wait else {
        return Ok(None);
    };
    if !after_id {
        return Err(
            "wait only applies to after_id: pass the newest message id you have as \
                    after_id"
                .into(),
        );
    }
    if !(1..=MAX_WAIT_S).contains(&seconds) {
        return Err(format!("wait must be between 1 and {MAX_WAIT_S} seconds"));
    }
    Ok(Some(Duration::from_secs(seconds.into())))
}

/// `query` (an `after_id` page of `chat`) read until a message from the other
/// side is newer, or `wait` runs out; an empty page then continues from the
/// same `after_id`. Cancelling the request ends it at once.
pub async fn newer(
    telegram: &dyn Telegram,
    chat: ChatRef,
    query: HistoryQuery,
    wait: Duration,
    context: &RequestContext<RoleServer>,
) -> Result<MessagesAnswer, TgError> {
    let after_id = query
        .after_id
        .ok_or_else(|| TgError::InvalidInput("wait needs after_id".into()))?;
    // Subscribed before the first read, so nothing pushed after it is missed.
    let watch = telegram.watch_messages()?;
    let progress = context.meta.get_progress_token();
    let waiting = wait::wait_newer(
        watch,
        chat.chat(),
        wait,
        || telegram.get_messages(chat, query),
        |waited| report(&context.peer, progress.clone(), waited, wait),
    );
    let waited = tokio::select! {
        waited = tokio::time::timeout(wait + OVERRUN, waiting) => waited
            .map_err(|_| TgError::Upstream(SLOW.into()))??,
        () = context.ct.cancelled() => {
            tracing::info!(chat = %chat.chat(), "get_messages wait cancelled");
            return Err(TgError::Upstream("the client cancelled the call".into()));
        }
    };
    let mut page = waited.page;
    if page.messages.is_empty() {
        page.next_after_id = Some(after_id);
    }
    let seconds = u32::try_from(waited.waited.as_secs()).unwrap_or(MAX_WAIT_S);
    tracing::info!(
        chat = %chat.chat(),
        waited_s = seconds,
        messages = page.messages.len(),
        "get_messages waited for newer messages"
    );
    Ok(MessagesAnswer {
        page,
        waited: Some(seconds),
    })
}

/// One `notifications/progress`: seconds waited out of `wait`. Best effort.
async fn report(
    peer: &Peer<RoleServer>,
    token: Option<ProgressToken>,
    waited: Duration,
    wait: Duration,
) {
    let Some(token) = token else {
        return;
    };
    let mut progress = ProgressNotificationParam::new(token, waited.as_secs_f64());
    progress.total = Some(wait.as_secs_f64());
    progress.message = Some("waiting for a newer message".into());
    let _ = tokio::time::timeout(PROGRESS_SEND, peer.notify_progress(progress)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_needs_after_id_and_at_most_25_seconds() {
        assert_eq!(check(None, false), Ok(None));
        assert_eq!(check(Some(20), true), Ok(Some(Duration::from_secs(20))));
        assert!(check(Some(20), false).unwrap_err().contains("after_id"));
        for wrong in [0, 26] {
            assert!(
                check(Some(wrong), true)
                    .unwrap_err()
                    .contains("between 1 and 25")
            );
        }
    }
}
