//! Changing a message already in a Chat (#209), independent of grammers/TL:
//! editing the text of one of the Account's own messages (`edit_message`,
//! `messages.editMessage`) and pinning or unpinning a message
//! (`pin_message`, `messages.updatePinnedMessage`).
//!
//! Neither is a new message, so neither counts against the Chat's Send cap;
//! both spend the Writes budget. Whether the Account may do it (the author,
//! Telegram's edit window, the right to pin) is Telegram's to say: its
//! refusals come back as what happened and that nothing changed.

use super::{
    TgError,
    chats::{ChatId, ChatRef},
    markdown::FormattedText,
    messages::RawHistoryMessage,
};

/// A new text for message `message_id` of `chat`, already formatted and
/// checked like a sent message's ([`super::compose::prepare_message`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditMessage {
    pub chat: ChatRef,
    pub message_id: i32,
    /// Never empty: a message has text.
    pub text: FormattedText,
}

/// What an edit did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edited {
    pub chat: ChatId,
    pub message_id: i32,
    /// False: the message already read so (`MESSAGE_NOT_MODIFIED`), nothing
    /// was changed and no "edited" mark added.
    pub changed: bool,
}

/// Pin message `message_id` of `chat`, or unpin it; silent unless `notify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinMessage {
    pub chat: ChatRef,
    pub message_id: i32,
    pub unpin: bool,
    pub notify: bool,
}

/// What a pin did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pinned {
    pub chat: ChatId,
    pub message_id: i32,
    /// True: the message is pinned now; false: it is not.
    pub pinned: bool,
}

/// Whether `message` of `chat` is one `edit_message` may change, before
/// Telegram is asked: the Account's own, and a text message (a link preview
/// is text; any other media is not).
pub fn editable(chat: ChatId, message: &RawHistoryMessage) -> Result<(), TgError> {
    if !message.out {
        return Err(not_the_author(chat, message.id));
    }
    if message.media.is_some() {
        return Err(has_media(chat, message.id));
    }
    Ok(())
}

/// How a refusal ends: nothing happened.
const UNCHANGED: &str = "nothing was changed";

/// The message isn't one of the Account's (`MESSAGE_AUTHOR_REQUIRED`, or
/// seen before Telegram is asked).
pub fn not_the_author(chat: ChatId, message_id: i32) -> TgError {
    TgError::InvalidInput(format!(
        "message {message_id} of {chat} was not sent by this account, and only its own \
         messages can be edited (MESSAGE_AUTHOR_REQUIRED): {UNCHANGED}"
    ))
}

/// Telegram's edit window for the message has passed
/// (`MESSAGE_EDIT_TIME_EXPIRED`).
pub fn edit_time_expired(chat: ChatId, message_id: i32) -> TgError {
    TgError::InvalidInput(format!(
        "message {message_id} of {chat} is too old to edit: Telegram's edit window for it has \
         passed (MESSAGE_EDIT_TIME_EXPIRED); {UNCHANGED}. Send a new message instead"
    ))
}

/// The message carries media: `edit_message` changes text only, and a
/// media message's text is its caption.
pub fn has_media(chat: ChatId, message_id: i32) -> TgError {
    TgError::InvalidInput(format!(
        "message {message_id} of {chat} carries media: edit_message changes the text of text \
         messages only, never a caption or the media; {UNCHANGED}"
    ))
}

/// No such message in the Chat.
pub fn no_such_message(chat: ChatId, message_id: i32) -> TgError {
    TgError::InvalidInput(format!(
        "message {message_id} is not a message of {chat} (MESSAGE_ID_INVALID); ids come from \
         get_messages. {UNCHANGED}"
    ))
}

/// The Account may not edit in the Chat.
pub fn cant_edit(chat: ChatId, code: &str) -> TgError {
    TgError::InvalidInput(format!(
        "this account can't edit messages in {chat}: Telegram refused the edit ({code}); \
         {UNCHANGED}"
    ))
}

/// The Account has no right to pin in the Chat (`CHAT_ADMIN_REQUIRED` and
/// the like).
pub fn no_right_to_pin(chat: ChatId, code: &str, unpin: bool) -> TgError {
    let what = if unpin { "unpin" } else { "pin" };
    TgError::InvalidInput(format!(
        "this account has no right to {what} messages in {chat}: Telegram refused it ({code}); \
         {UNCHANGED}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(err: TgError) -> String {
        match err {
            TgError::InvalidInput(msg) => msg,
            other => panic!("expected invalid input, got {other:?}"),
        }
    }

    #[test]
    fn every_refusal_says_what_happened_and_that_nothing_changed() {
        let chat = ChatId::User(7);
        for (err, says) in [
            (not_the_author(chat, 5), "was not sent by this account"),
            (edit_time_expired(chat, 5), "too old to edit"),
            (has_media(chat, 5), "carries media"),
            (no_such_message(chat, 5), "is not a message of user:7"),
            (
                cant_edit(chat, "CHAT_WRITE_FORBIDDEN"),
                "CHAT_WRITE_FORBIDDEN",
            ),
            (
                no_right_to_pin(chat, "CHAT_ADMIN_REQUIRED", false),
                "no right to pin messages in user:7",
            ),
            (
                no_right_to_pin(chat, "CHAT_ADMIN_REQUIRED", true),
                "no right to unpin",
            ),
        ] {
            let msg = message(err);
            assert!(msg.contains(says), "{msg}");
            assert!(msg.contains("nothing was changed"), "{msg}");
        }
    }
}
