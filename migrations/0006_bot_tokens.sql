-- Bot tokens (#219, ADR-0012): the Serverless CLI tokens a Grant's user
-- pasted on a Connect link's page, one row per bot. Each token is sealed with
-- the Grant's Session key (ADR-0003), bound to the Grant and the bot
-- (`tg-mcp/bot-token/v1:<grant_id>:<bot_id>`): a dump opens none of them.
-- Deleting the Grant (revoke, /forget, the expiry purge) erases its tokens.

CREATE TABLE bot_tokens (
    grant_id      TEXT    NOT NULL REFERENCES grants(id) ON DELETE CASCADE,
    bot_id        INTEGER NOT NULL,                 -- the bot's Telegram user id, from the probe run
    app_id        TEXT    NOT NULL,                 -- `app<id>`, the token's public part
    username      TEXT,                             -- the bot's, without @
    sealed_token  BLOB    NOT NULL,                 -- nonce || XChaCha20-Poly1305(Session key)
    created_at    INTEGER NOT NULL,                 -- unix seconds
    replaced_at   INTEGER,
    PRIMARY KEY (grant_id, bot_id)
) STRICT;
