//! What several scenarios do the same way.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::run::McpSession;

/// The error a call was expected to answer: Err(message) containing `want`.
pub fn refused(
    what: &str,
    answer: std::result::Result<Value, String>,
    want: &str,
) -> Result<String> {
    match answer {
        Err(message) if message.contains(want) => Ok(message),
        Err(message) => bail!("{what}: the error doesn't say {want:?}: {message}"),
        Ok(value) => bail!("{what}: answered {value} instead of an error saying {want:?}"),
    }
}

/// The newest message `from` sent in `chat` (in `topic`, for a forum).
pub async fn newest_from(
    session: &McpSession,
    chat: &str,
    from: i64,
    topic: Option<i64>,
) -> Result<i64> {
    Ok(*messages_from(session, chat, from, topic, 20)
        .await?
        .first()
        .with_context(|| format!("no message from {from} in {chat}"))?)
}

/// The ids of the messages `from` sent among the latest `limit` of `chat`,
/// newest first.
pub async fn messages_from(
    session: &McpSession,
    chat: &str,
    from: i64,
    topic: Option<i64>,
    limit: i64,
) -> Result<Vec<i64>> {
    let mut args = json!({ "chat_id": chat, "limit": limit });
    if let Some(t) = topic {
        args["topic"] = json!(t);
    }
    let page = session.call("get_messages", args).await?;
    Ok(page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| {
            m["sender"]["id"].as_str().is_some_and(|s| {
                s == format!("user:{from}") || s.starts_with(&format!("user:{from}~"))
            })
        })
        .filter_map(|m| m["id"].as_i64())
        .collect())
}

/// The newest message in a forum Topic (1: General), not the Topic's own
/// service message.
pub async fn newest_in_topic(session: &McpSession, forum: &str, topic: i64) -> Result<i64> {
    let page = session
        .call(
            "get_messages",
            json!({ "chat_id": forum, "topic": topic, "limit": 5 }),
        )
        .await?;
    page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_i64())
        .find(|id| *id != topic)
        .with_context(|| format!("no message in Topic {topic} of {forum}"))
}

/// The ids of the latest `limit` messages of `chat`, newest first.
pub async fn latest(session: &McpSession, chat: &str, limit: i64) -> Result<Vec<i64>> {
    let page = session
        .call("get_messages", json!({ "chat_id": chat, "limit": limit }))
        .await?;
    Ok(page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_i64())
        .collect())
}

/// The texts of the latest `limit` messages of `chat`.
pub async fn latest_texts(session: &McpSession, chat: &str, limit: i64) -> Result<Vec<String>> {
    let page = session
        .call("get_messages", json!({ "chat_id": chat, "limit": limit }))
        .await?;
    Ok(page["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["text"].as_str().map(str::to_string))
        .collect())
}

/// The description of `tool` in a `tools/list`.
pub fn description<'a>(tools: &'a [Value], tool: &str) -> Result<&'a str> {
    tools
        .iter()
        .find(|t| t["name"] == json!(tool))
        .and_then(|t| t["description"].as_str())
        .with_context(|| format!("tools/list has no {tool} with a description"))
}

/// Polls `check` up to `tries` times, a second apart, until it holds.
pub async fn eventually<F, Fut>(tries: usize, mut check: F) -> Result<bool>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    for i in 0..tries {
        if check().await? {
            return Ok(true);
        }
        if i + 1 < tries {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
    Ok(false)
}

/// Whether the run's error stops all further calls into the account (a
/// Telegram limit or the interlock): cleaning up must not go on then.
pub fn stops_everything(err: &anyhow::Error) -> bool {
    crate::blocked::find(err).is_some()
        || err
            .chain()
            .any(|c| c.downcast_ref::<crate::run::Interlock>().is_some())
}

/// The server's log so far (colours stripped), when the harness started the
/// server; `None` against a server elsewhere (`--target`).
pub fn server_log(run: &crate::run::Run) -> Result<Option<String>> {
    let Some(observed) = &run.world.observed else {
        return Ok(None);
    };
    let bytes = observed.log.read()?;
    Ok(Some(
        String::from_utf8_lossy(&crate::invariants::strip_ansi(&bytes)).into_owned(),
    ))
}
