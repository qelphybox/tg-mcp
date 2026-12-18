//! How many messages of each kind a Chat has (get_chat_info `counts`, #168),
//! independent of grammers/TL: one `messages.getSearchCounters` call with a
//! filter per [`Counted`] kind, in a forum per Topic.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The kinds get_chat_info counts, in the order their filters go to
/// Telegram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counted {
    Photos,
    Videos,
    /// Files (documents).
    Files,
    /// Messages with a link.
    Links,
    Voice,
    /// Round video messages.
    VideoNotes,
    Gifs,
    Music,
    Polls,
    Pinned,
}

impl Counted {
    pub const ALL: [Counted; 10] = [
        Counted::Photos,
        Counted::Videos,
        Counted::Files,
        Counted::Links,
        Counted::Voice,
        Counted::VideoNotes,
        Counted::Gifs,
        Counted::Music,
        Counted::Polls,
        Counted::Pinned,
    ];
}

/// One `messages.searchCounter`: a kind and Telegram's count of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawCounter {
    pub kind: Counted,
    pub count: i32,
    /// Telegram says the count is approximate (`inexact`).
    pub inexact: bool,
}

/// How many messages of each kind a Chat (or a forum Topic) has, as
/// Telegram counts them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MessageCounts {
    pub photos: u32,
    pub videos: u32,
    /// Files sent as documents, as Telegram's document filter counts them.
    pub files: u32,
    /// Messages with a link in their text.
    pub links: u32,
    pub voice: u32,
    /// Round video messages.
    pub video_notes: u32,
    pub gifs: u32,
    pub music: u32,
    pub polls: u32,
    pub pinned: u32,
    /// Telegram counted some of these approximately.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approximate: bool,
}

/// The counts from Telegram's counters; a kind it didn't answer is 0.
pub fn assemble(counters: &[RawCounter]) -> MessageCounts {
    let mut counts = MessageCounts::default();
    for c in counters {
        let n = u32::try_from(c.count).unwrap_or(0);
        let slot = match c.kind {
            Counted::Photos => &mut counts.photos,
            Counted::Videos => &mut counts.videos,
            Counted::Files => &mut counts.files,
            Counted::Links => &mut counts.links,
            Counted::Voice => &mut counts.voice,
            Counted::VideoNotes => &mut counts.video_notes,
            Counted::Gifs => &mut counts.gifs,
            Counted::Music => &mut counts.music,
            Counted::Polls => &mut counts.polls,
            Counted::Pinned => &mut counts.pinned,
        };
        *slot = n;
        counts.approximate |= c.inexact;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_counter_fills_its_kind_and_any_inexact_one_makes_them_approximate() {
        let counts = assemble(&[
            RawCounter {
                kind: Counted::Photos,
                count: 3,
                inexact: false,
            },
            RawCounter {
                kind: Counted::Links,
                count: 1200,
                inexact: true,
            },
            RawCounter {
                kind: Counted::Pinned,
                count: -1,
                inexact: false,
            },
        ]);
        assert_eq!(
            counts,
            MessageCounts {
                photos: 3,
                links: 1200,
                approximate: true,
                ..MessageCounts::default()
            }
        );
    }
}
