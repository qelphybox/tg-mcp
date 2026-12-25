# tg-mcp

A public remote MCP server that gives AI clients read access to a user's personal Telegram account, and writes when its Grant has the `write` Scope, onboarded with a URL and a QR login.

## Identity and access

**Account**:
The user's personal Telegram account that the server reads on their behalf.
_Avoid_: user (ambiguous with Telegram users inside chats), profile

**Grant**:
One authorization of one MCP client to one Account, created by finishing the Login flow. Owns exactly one Telegram session and one Session key. Revoking it logs the Telegram session out.
_Avoid_: connection, authorization, link

**Telegram session**:
The serialized grammers/MTProto state (auth key, DC, peer data) that lets the server act as the Account. Stored only encrypted with the Session key.
_Avoid_: session (unqualified), login

**Session key**:
The random per-Grant symmetric key that encrypts the Telegram session. Never stored in plaintext; recoverable only from a Token.
_Avoid_: master key, secret

**Token**:
An OAuth access or refresh token issued for a Grant. Its secret half unwraps the Session key; the server stores only a verifier and the wrapped key.
_Avoid_: API key, session token

**Wrapped key**:
A copy of the Session key encrypted under a key derived from one Token's secret. One per live Token, and per consumed refresh Token during its Grace window.

**Grace window**:
The 60 seconds after a refresh Token's first use in which it still works like a live one. Presenting it after that revokes its Grant (ADR-0003).
_Avoid_: leeway, reuse interval

## Onboarding

**Login flow**:
The browser part of OAuth authorization: QR login, optional 2FA password, then Consent. Ends with an authorization code. `/forget` runs the same QR login and password steps to prove who owns the Account, then deletes its Grants instead; that login never ends in a code.
_Avoid_: signup, auth (unqualified)

**QR login**:
Telegram login by scanning a `tg://login` QR code (`auth.exportLoginToken` / `updateLoginToken`) from an already-logged-in Telegram app.

**Cloud password**:
The Account's Telegram two-step verification password. Asked for on the login page after QR login when the Account has one, checked once via SRP (`account.getPassword` + `auth.checkPassword`), never stored or logged.
_Avoid_: 2FA code, PIN

**Telegram app**:
The api_id/api_hash pair, registered at my.telegram.org, that the server's Login flows and Telegram sessions go through. From `TG_MCP_API_ID` / `TG_MCP_API_HASH`, else the Built-in app.
_Avoid_: API key, client id, credentials (unqualified)

**Built-in app**:
The Telegram app compiled into official images from CI secrets (ADR-0007): a separate app, on its own phone number, from the one production uses. Extractable from the binary, so it is not a secret.
_Avoid_: default app, shared credentials

**Consent**:
The screen where the user chooses the Grant's Scopes before a Grant is created: Read, Drafts, Bots and Write, as checkboxes (ADR-0012). Read is shown ticked and disabled; nothing else is ticked when it opens, whatever the client asked for. Ticking Write shows Drafts and Bots as included.

## Writing on the Account's behalf

**Scope**:
A kind of access a Grant has, a flag (ADR-0012): `read` (always) covers every tool that only fetches data; `draft` covers `save_draft`, so nothing others can see happens in the user's name; `bots` covers the bot tools (see Bots); `write` covers every tool that changes anything in Telegram, in any Chat a tool can name, within the Writes budget, the Send cap and the never-list, and implies `draft` and `bots`. `draft` and `bots` are independent of each other. A granted `scope` is `read`, `read draft`, `read bots`, `read draft bots` or `read write`. Chosen by the user on the Consent screen and stored with the Grant; changing Scopes means a new Grant. A tool is neither listed nor callable without its Scope. Grants stored with `draft` before 0.5.0 are `draft`; those stored with `send` or `organize` and no other Scope are read-only. The operator's `TG_MCP_WRITES` (`on`, `drafts`, `off`) caps every Grant while it is set: `drafts` keeps `read` and `draft`, `off` keeps `read`.
_Avoid_: permission, role, right, mode, allow-list

**Bots**:
The `bots` Scope's reach (#213, ADR-0012): deploying and running the bots the user connects on Telegram Serverless, each reached only through a token the user pastes on a separate one-time page, never in the chat, sealed with the Grant's Session key. Nothing in the user's Chats: a deployed bot answers people as the bot, not as the user. Beta: Telegram's Serverless protocol is undocumented. Tools: `connect_bot`, `list_bots`, `forget_bot` (#219); deploying and running come in #220.
_Avoid_: bot access, Serverless scope

**Bot token**:
A bot's Telegram Serverless CLI token, `app<id>:<secret>`, copied from CLI Access in @BotFather (#219). The user pastes it on a Connect link's page, never in the chat; the server checks it with Telegram (`GET /get`), finds which bot it is with the probe run (`api.getMe()` in `POST /run`, which deploys nothing), and stores it sealed with the Grant's Session key, one row per Grant and bot, at most 10 per Grant. The agent never sees it. Revoking the Grant erases it; the bot keeps running in Telegram. Logs carry the bot id and `app<id>`, never the secret part.
_Avoid_: bot API token (that is the `123:ABC` token of the Bot API, a different one), CLI secret

**Connect link**:
A one-time link to the page where the user pastes a Bot token, made by `connect_bot` (with `bot_id`: a replace link, which accepts only that bot's token and keeps the old one until the new one passed every check). In memory only, like a Media link, holding the Grant's Session key: 15 minutes, at most 3 open per Grant, used up by one successful paste, gone on restart or revoke; afterwards a bare 404.
_Avoid_: paste link, token link

**Writes budget**:
How many writes (Drafts, sent messages, reactions, marking as read) an Account may make in any 10 minutes, 20 by default, on top of the request budget every call to Telegram shares. A write over it fails at once with the wait; it never waits or queues.
_Avoid_: write quota, rate limit (unqualified)

**Send cap**:
How many messages the Account may send to one Chat in any minute, 5 by default. Only sent messages count, not reactions, marking as read or Drafts. Counted when the message goes to Telegram; over the cap it fails at once with the wait and is never queued.
_Avoid_: per-chat limit, throttle

**Duplicate guard**:
`send_message`'s refusal to send the same text (as the Chat shows it: text and formatting) to the same Chat again within 60 seconds of a send by the same Account, whichever Grant or MCP session asks; it answers "already sent: message N". Keeps only a keyed hash of the text, in memory. Unrelated to `random_id`, which stops one message from going out twice.
_Avoid_: dedup, idempotency

**Draft**:
Unsent text in a Chat's input field of the Account, synced to all its devices: one per Chat, or per Topic in a forum, and a new one replaces it. Only the user sends it.
_Avoid_: pending message, unsent message

## Runtime

**Live client**:
A connected grammers client for one Grant, held in memory with its decrypted Telegram session while the Grant is active; evicted after an idle TTL.
_Avoid_: connection, worker

**Client pool**:
The set of Live clients, keyed by Grant.

**Chat**:
Any Telegram dialog the Account can see: private chat, group, supergroup or channel.
_Avoid_: dialog, conversation, peer (peer is the MTProto term; use it only in code that talks MTProto)

**Chat id**:
How the tools name a Chat: `user:N~H`, `channel:N~H` or `chat:N` (basic group), where `H` is the user's or channel's access hash, so an id is resolved without a lookup. Ids without `~H`, issued before ids carried it, are still accepted and looked up in the dialog list.
_Avoid_: peer id, chat handle

**Archive**:
Telegram's single built-in place for Chats the user moved out of the main chat list. A Chat is either archived or not.
_Avoid_: archived folder, folder (unqualified)

**Chat folder**:
A user-defined, named grouping of Chats ("Work", "Family"), shown as tabs in Telegram apps. A Chat can be in several Chat folders, and in none. Unrelated to the Archive. Defined either as an explicit list (pinned and included Chats, minus excluded ones) or also by rules (kinds of Chats such as contacts or groups, or leaving out muted, read or archived ones). A shared Chat folder (chatlist) is always a list.
_Avoid_: folder (unqualified), filter, tab

**Topic**:
A separate message stream inside a forum supergroup, with its own title. Every message of a forum belongs to exactly one Topic; the tools name it by its id, which is the id of the message that created it, and General, every forum's first Topic, is 1.
_Avoid_: thread (a thread is a chain of replies), subchat

**Comment**:
A message under a channel post. It lives in the channel's discussion group (the supergroup linked to the channel) and replies, directly or through another comment, to the group's copy of the post. The tools count a post's comments (`comments`) and read them with get_messages `comments_of`.
_Avoid_: reply (any message can be replied to), thread

**Rich message**:
A message whose content is page blocks (paragraphs, lists, tables, collapsible sections, photos: Telegram's Instant View blocks, `message.rich_message`) rather than, or besides, its plain text. The tools read it as plain lines after the plain text.
_Avoid_: Instant View (that is a web page's preview), formatted message

**Media link**:
A short-lived URL that lets whoever holds it download the media of one message, without a Token.
_Avoid_: download token, file URL

**Message link**:
A `https://t.me/…` URL that opens one message in the Telegram apps: `t.me/<username>/<id>` in a channel or supergroup with a public @username, `t.me/c/<channel id>/<id>` (members only) in one without. Computed by the server, never fetched; private chats and basic groups have none. Carries no credential, unlike a Media link.
_Avoid_: permalink, share link

**Album**:
Messages sent together as one post (Telegram's `grouped_id`): up to 10 photos, videos or files with consecutive ids in one Chat. get_media `view` shows an album, not just the one message.
_Avoid_: media group, gallery

**Transcription**:
The text of what is said in a voice message or video message, read by get_media `transcribe`: Telegram's own (`messages.transcribeAudio`; the audio never leaves Telegram; needs Telegram Premium, or the weekly free trial of an Account without it), or, when Telegram won't and the server has it on, the Server's speech-to-text. `transcribed_by` says which.
_Avoid_: recognition

**Server speech-to-text**:
A self-hosted server's own transcription of a voice message or video message (whisper.cpp, a model the operator mounts), used only when Telegram won't transcribe for the Account. Opt-in: the `-stt` image with `TG_MCP_STT_MODEL`; never on the hosted instance, never a third party (ADR-0006).
_Avoid_: STT service, cloud transcription

**Search hit**:
One message found by a search, together with its Chat and a snippet of its text around the match.
_Avoid_: result, match

**MCP session**:
The streamable-HTTP session identified by `Mcp-Session-Id`. Unrelated to the Telegram session.

## Acceptance

**Test account**:
An Account set aside for acceptance runs, holding nothing of value, which the harness may change in any way. Every write of a run must land in it, never in a real user's Account.
_Avoid_: test user, sandbox account

**Driver**:
The harness's own logged-in Telegram app on the Test account, standing in for the user's phone: it accepts QR logins and reads what really happened in Telegram. Not a Telegram session in this glossary's sense: no Grant, Session key or Token owns it.
_Avoid_: test session, bot, phone (unqualified)

**Peer**:
A second Telegram account, controlled by the harness, that plays the other side of a Chat: it writes to the Test account, owns or joins its test Chats, votes, comments and reacts.
_Avoid_: friend, second user, counterpart

**Acceptance app**:
The Telegram app registered on the Test account's phone number that acceptance runs log in through, apart from production's app and the Built-in app, so that Telegram limiting it can't affect real users' logins.
_Avoid_: test credentials, dev app

**Human check**:
An acceptance step only a person can judge, such as how something looks on a phone or how a real MCP client behaves: the harness prepares the state, then asks one concrete question with its expected answer.
_Avoid_: manual test, UAT, visual check
