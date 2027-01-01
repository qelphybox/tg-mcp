-- Messages this server sent (#210), so that delete_messages deletes only
-- those: the Account, the Chat, the message id and when. Never the text.
-- Per Account, not per Grant, like the duplicate guard: the Chat sees the
-- Account write whichever app asked. Rows older than 48 hours are purged on
-- the hourly sweep and ignored when read, so nothing here outlives the
-- window by more than an hour.

CREATE TABLE sent_messages (
    account_id  INTEGER NOT NULL,                 -- Telegram user id
    chat        TEXT    NOT NULL,                 -- `user:<id>`, `chat:<id>` or `channel:<id>`, no access hash
    message_id  INTEGER NOT NULL,
    sent_at     INTEGER NOT NULL,                 -- unix seconds
    PRIMARY KEY (account_id, chat, message_id)
) STRICT;

CREATE INDEX sent_messages_sent_at ON sent_messages(sent_at);
