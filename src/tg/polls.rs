//! Polls the Account sends and votes in (#211), independent of grammers/TL.
//!
//! A poll to send is a [`NewPoll`]: checked question and options, placed like
//! a message ([`super::compose::place`]), with the `random_id` Telegram
//! deduplicates sends by (`messages.sendMedia` with `inputMediaPoll`). It is a
//! send: the Send cap, the duplicate guard and the Writes budget, like a text.
//! Quizzes are not offered.
//!
//! A vote is a [`Vote`]: option indexes in the poll's order, checked against
//! the poll itself ([`ballot`]) before `messages.sendVote`. An empty list
//! retracts the vote. A quiz is never answered: its answer is final.

use super::{
    TgError,
    chats::{ChatId, ChatRef},
    markdown::FormattedText,
    send::random_id,
};

/// Telegram's limit on a poll's question, in characters.
pub const MAX_QUESTION_CHARS: usize = 255;
/// Telegram's limit on one option, in characters.
pub const MAX_OPTION_CHARS: usize = 100;
/// A poll has at least this many options.
pub const MIN_OPTIONS: usize = 2;
/// At most this many options in a poll this server sends.
pub const MAX_OPTIONS: usize = 10;

/// A poll to send, as `messages.sendMedia` takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPoll {
    pub chat: ChatRef,
    pub question: String,
    /// [`MIN_OPTIONS`] to [`MAX_OPTIONS`], each different.
    pub options: Vec<String>,
    /// More than one option may be chosen.
    pub multiple: bool,
    /// Nobody sees who voted for what.
    pub anonymous: bool,
    pub topic: Option<i32>,
    /// Telegram's `random_id`: the same id is never sent twice.
    pub random_id: i64,
}

impl NewPoll {
    /// A checked poll with a fresh `random_id`: the question and each option
    /// trimmed, non-empty and within Telegram's limits, the options
    /// different from each other.
    pub fn new(
        chat: ChatRef,
        question: &str,
        options: &[String],
        multiple: bool,
        anonymous: bool,
        topic: Option<i32>,
    ) -> Result<Self, TgError> {
        let question = question.trim();
        if question.is_empty() {
            return Err(invalid("`question` is empty"));
        }
        let length = question.chars().count();
        if length > MAX_QUESTION_CHARS {
            return Err(invalid(format!(
                "`question` is {length} characters; Telegram takes at most {MAX_QUESTION_CHARS}"
            )));
        }
        if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&options.len()) {
            return Err(invalid(format!(
                "a poll has {MIN_OPTIONS} to {MAX_OPTIONS} `options`, not {}",
                options.len()
            )));
        }
        let mut checked: Vec<String> = Vec::with_capacity(options.len());
        for (i, option) in options.iter().enumerate() {
            let option = option.trim();
            if option.is_empty() {
                return Err(invalid(format!("option {i} is empty")));
            }
            let length = option.chars().count();
            if length > MAX_OPTION_CHARS {
                return Err(invalid(format!(
                    "option {i} is {length} characters; Telegram takes at most {MAX_OPTION_CHARS}"
                )));
            }
            if let Some(same) = checked.iter().position(|o| o == option) {
                return Err(invalid(format!(
                    "options {same} and {i} are the same; each option must differ"
                )));
            }
            checked.push(option.to_string());
        }
        Ok(Self {
            chat,
            question: question.to_string(),
            options: checked,
            multiple,
            anonymous,
            topic,
            random_id: random_id(),
        })
    }

    /// What the duplicate guard compares: the question and the options, as
    /// one text. The same poll twice within its window is not sent again.
    pub fn guarded_text(&self) -> FormattedText {
        let mut text = format!("poll\u{0}{}", self.question);
        for option in &self.options {
            text.push('\u{0}');
            text.push_str(option);
        }
        FormattedText {
            text,
            entities: Vec::new(),
        }
    }
}

/// A vote on message `message_id` of `chat`: option indexes in the poll's
/// order, each once; empty retracts the Account's vote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vote {
    pub chat: ChatRef,
    pub message_id: i32,
    pub options: Vec<usize>,
}

/// What a vote did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Voted {
    pub chat: ChatId,
    pub message_id: i32,
    /// The options voted for; empty when the vote was retracted.
    pub options: Vec<usize>,
}

/// What [`ballot`] needs of a poll: its state and its options' bytes, in
/// the poll's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VotablePoll {
    pub quiz: bool,
    pub closed: bool,
    pub multiple_choice: bool,
    pub options: Vec<Vec<u8>>,
}

/// How a refused vote ends: nothing happened.
const UNCHANGED: &str = "nothing was voted";

/// The options' bytes `messages.sendVote` takes for `chosen` of `poll`, or
/// why this vote can't be cast.
pub fn ballot(
    poll: &VotablePoll,
    chosen: &[usize],
    chat: ChatId,
    message_id: i32,
) -> Result<Vec<Vec<u8>>, TgError> {
    if poll.quiz {
        return Err(invalid(format!(
            "message {message_id} of {chat} is a quiz: its answer is final, and this server \
             doesn't answer quizzes; {UNCHANGED}. The user can answer it in Telegram"
        )));
    }
    if poll.closed {
        return Err(invalid(format!(
            "the poll of message {message_id} of {chat} is closed: it takes no more votes; \
             {UNCHANGED}"
        )));
    }
    if chosen.len() > 1 && !poll.multiple_choice {
        return Err(invalid(format!(
            "the poll of message {message_id} of {chat} takes one option, not {}; {UNCHANGED}",
            chosen.len()
        )));
    }
    chosen
        .iter()
        .map(|&i| {
            poll.options.get(i).cloned().ok_or_else(|| {
                invalid(format!(
                    "the poll of message {message_id} of {chat} has options 0 to {}, not {i}; \
                     {UNCHANGED}",
                    poll.options.len().saturating_sub(1)
                ))
            })
        })
        .collect()
}

/// Message `message_id` of `chat` has no poll (or is not there).
pub fn not_a_poll(chat: ChatId, message_id: i32) -> TgError {
    invalid(format!(
        "message {message_id} of {chat} is not a poll (or is not there); {UNCHANGED}"
    ))
}

/// Telegram refused the vote (`code`).
pub fn cant_vote(chat: ChatId, message_id: i32, code: &str) -> TgError {
    invalid(format!(
        "Telegram refused the vote on message {message_id} of {chat} ({code}); {UNCHANGED}"
    ))
}

fn invalid(message: impl Into<String>) -> TgError {
    TgError::InvalidInput(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat() -> ChatRef {
        "chat:5".parse().unwrap()
    }

    fn options(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn a_poll_is_checked_and_trimmed() {
        let poll = NewPoll::new(
            chat(),
            "  Lunch?  ",
            &options(&[" Here", "There "]),
            false,
            true,
            None,
        )
        .unwrap();
        assert_eq!(poll.question, "Lunch?");
        assert_eq!(poll.options, ["Here", "There"]);
        assert_ne!(poll.random_id, 0);

        let refused = |question: &str, list: &[&str]| {
            NewPoll::new(chat(), question, &options(list), false, true, None)
                .unwrap_err()
                .to_string()
        };
        assert!(refused(" ", &["a", "b"]).contains("`question` is empty"));
        assert!(refused(&"q".repeat(256), &["a", "b"]).contains("at most 255"));
        assert!(refused("q", &["a"]).contains("2 to 10 `options`, not 1"));
        let eleven: Vec<String> = (0..11).map(|i| i.to_string()).collect();
        assert!(
            NewPoll::new(chat(), "q", &eleven, false, true, None)
                .unwrap_err()
                .to_string()
                .contains("not 11")
        );
        assert!(refused("q", &["a", " "]).contains("option 1 is empty"));
        assert!(refused("q", &["a", &"b".repeat(101)]).contains("at most 100"));
        assert!(refused("q", &["a", "b", " a"]).contains("options 0 and 2 are the same"));
    }

    #[test]
    fn the_guard_tells_polls_apart_by_question_and_options() {
        let poll = |q: &str, list: &[&str]| {
            NewPoll::new(chat(), q, &options(list), false, true, None)
                .unwrap()
                .guarded_text()
        };
        assert_eq!(poll("q", &["a", "b"]), poll("q ", &["a", "b"]));
        assert_ne!(poll("q", &["a", "b"]), poll("q", &["b", "a"]));
        assert_ne!(poll("q", &["ab", "c"]), poll("q", &["a", "bc"]));
        assert_ne!(poll("q", &["a", "b"]).text, "q");
    }

    #[test]
    fn a_ballot_picks_the_options_bytes_or_says_why_not() {
        let id = ChatId::Chat(5);
        let poll = VotablePoll {
            quiz: false,
            closed: false,
            multiple_choice: false,
            options: vec![b"0".to_vec(), b"1".to_vec(), b"2".to_vec()],
        };
        assert_eq!(ballot(&poll, &[2], id, 9).unwrap(), [b"2".to_vec()]);
        assert!(
            ballot(&poll, &[], id, 9).unwrap().is_empty(),
            "a retraction"
        );
        let error = |poll: &VotablePoll, chosen: &[usize]| {
            let e = ballot(poll, chosen, id, 9).unwrap_err().to_string();
            assert!(e.contains("nothing was voted"), "{e}");
            e
        };
        assert!(error(&poll, &[0, 1]).contains("takes one option, not 2"));
        assert!(error(&poll, &[3]).contains("options 0 to 2, not 3"));
        let multiple = VotablePoll {
            multiple_choice: true,
            ..poll.clone()
        };
        assert_eq!(ballot(&multiple, &[0, 2], id, 9).unwrap().len(), 2);
        let quiz = VotablePoll {
            quiz: true,
            ..poll.clone()
        };
        assert!(error(&quiz, &[0]).contains("is a quiz"));
        assert!(error(&quiz, &[]).contains("is a quiz"), "nor retracted");
        let closed = VotablePoll {
            closed: true,
            ..poll
        };
        assert!(error(&closed, &[0]).contains("is closed"));
    }
}
