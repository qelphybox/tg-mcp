# Waiting for a reply

Question (#99): can a tool wait for new messages in a Chat ("send this, then wait for the answer"), the way chigwell/telegram-mcp does with `wait_for_new_message`? Sources: the pinned crates as `cargo fetch` puts them (`~/.cargo/registry/src/index.crates.io-*/`, cited below as `grammers-mtsender-0.11.0/…`, `rmcp-3.9.0/…`), this repo at `3ed99f6`, the MCP spec pages (revisions 2026-07-28 and 2025-11-25), client docs and SDK sources as of 2026-12-07. Anything that no primary source confirmed is marked **unconfirmed**.

## Answer

It is feasible, and it is cheap, because most of the machinery already exists. One premise of the issue is wrong. The Live client already consumes Telegram's pushed updates. `forward_transcriptions` drains grammers' raw update channel for the whole life of every Live client. It keeps `updateTranscribedAudio` and drops the rest, new messages included (`src/tg/grammers.rs:2574-2590`, spawned at `:3028`). get_media `transcribe` already blocks on that feed for up to 20 s (`src/tg/transcribe.rs:37-40`, `:231-262`).

**Recommended shape: a bounded long poll on `get_messages` with `after_id`.** Add `wait` (seconds, 1–25, only together with `after_id`). The call first reads `after_id` as it does today. If nothing is newer, it sleeps on a per-Live-client hint feed (Chat id and message id, never text) that `forward_transcriptions` fills from `updateNewMessage`/`updateNewChannelMessage`/`updateShort*Message`. On a hint for that Chat, on a connection-lost marker, every ~10 s, and once more at the deadline, it reads `after_id` again through the limiter. The Telegram push is only a wake-up hint. `messages.getHistory` stays the source of truth, so a missed push costs latency, not correctness. The answer is the new messages, or an empty list with the same `next_after_id` when the wait ran out. The model calls again with the same cursor.

Why this shape, and not the alternatives:

| Option | Verdict |
|---|---|
| **Bounded long poll (`wait` on `get_messages after_id`)** | Chosen. Fits every client's timeout if it stays ≤ 25 s (below). Stateless: the cursor is the client's `after_id`, so eviction, restart and several MCP sessions per Grant lose nothing. No new tool (the #26 bar: extend an existing tool first). |
| Plain polling with `get_messages after_id` | Works today with no code (`src/mcp.rs:602-605`). But each poll is a model turn, and latency is however fast the model loops. It stays the fallback, and it is what the long poll degrades to. |
| Longer blocking (minutes) with `notifications/progress` | Progress resets the timer only in some clients (Claude Code's idle timer). The TS SDK default does not reset (`resetTimeoutOnProgress: false`), and claude.ai has a hard 240 s per call. It holds a Live client and an HTTP stream open for nothing. Worth adding later as a nicety, not as the mechanism. |
| Resource subscriptions (`resources/subscribe`, `subscriptions/listen`) | No. claude.ai does not support them. A `notifications/resources/updated` wakes no model turn by itself. Revision 2026-07-28 replaced the RPC with a long-lived `subscriptions/listen` stream, and a subscription would keep a Live client open as long as the client listens, which breaks "idle Account ≈ 0" (ADR-0004). |
| MCP Tasks | Not now. 2025-11-25 calls them experimental, and 2026-07-28 moved them to an extension. In claude.ai and Claude Code they exist only on some surfaces and plans. A task waiting for minutes to hours needs a Live client held that long. Revisit if "notify me when X answers" becomes a real ask. |

**Max wait: 25 s, default 20 s.** The binding limit is our own production path. kamal-proxy's `response_timeout: 30` (`config/deploy.yml:45`) is an HTTP `ResponseHeaderTimeout` (`kamal-proxy@ebcd073 internal/server/target.go:302`). rmcp sends no headers on a 2026-07-28 (stateless) request until the handler emits its first message (`rmcp-3.9.0/src/transport/streamable_http_server/tower.rs:1697-1735`). So a silent 30-second wait would be cut off by the proxy for modern clients. The next limits up are 60 s: the TS SDK's default request timeout and Claude Code's per-request timer. 20 s also matches `TRANSCRIBE_WAIT` and chigwell's practice.

## grammers 0.11.0: how updates arrive

| Fact | Source |
|---|---|
| `SenderPool::with_configuration` returns `{runner, handle, updates}`. `updates` is a bounded `mpsc::Receiver<UpdatesLike>` of `updates_channel_capacity`, default **100**. | `grammers-mtsender-0.11.0/src/sender_pool.rs:266-287`; `configuration.rs:59-63, 150` |
| When that channel is full, new updates are **dropped** (`try_send`, `Full` → count, `warn!` at most every 300 s). Nothing grows without bound and nothing blocks. A closed channel stops forwarding. | `sender_pool.rs:35, 540-560`; doc comment `configuration.rs:59-62` |
| Only the home-DC connection reports `UpdatesLike::ConnectionClosed` when its socket dies. The dead connection is then removed and **not reopened until the next request** to that DC. | `sender_pool.rs:300-308, 330-345, 563-567` |
| Each connection pings every 60 s with `ping_delay_disconnect(75)`. | `sender.rs:48-58, 399-411` |
| Undecodable pushes become `UpdatesLike::MalformedUpdates`, which grammers treats as a gap. | `sender.rs:504-515`; `grammers-session-0.11.0/src/message_box/adaptor.rs:381` |
| `Client::stream_updates(updates, UpdatesConfiguration)` wraps the raw channel in an `UpdatesReceiver`. The updates come out in order with gaps resolved, provided the peers' access hashes are in the session. | `grammers-client-0.11.0/src/client/updates.rs:59-87` |
| `UpdatesConfiguration { catch_up }` defaults to `false`: the stream starts from a fresh `MessageBoxes` and ignores what happened while offline. With `catch_up: true` it loads the stored state and fetches the difference. | `configuration.rs:68-74, 156-160`; `updates_receiver.rs:92-98` |
| The receiver's first `next()` calls `updates.getState` and **writes the state into the session** (`set_update_state`). Gaps call `updates.getDifference`/`getChannelDifference` (100 messages per channel for users), with a 0.5 s possible-gap wait and a 15 min no-updates deadline. | `updates_receiver.rs:126-147, 149-232`; `grammers-session-0.11.0/src/message_box/defs.rs:36, 40-49`; `message_box/mod.rs:600-617` |
| The receiver's calls go straight to `handle.do_invoke_in_dc`, **past tg-mcp's limiter**, and a `FLOOD_WAIT` there ends the stream with an error. | `updates_receiver.rs:249-255, 167-172, 219` |
| The receiver buffers in an unbounded `VecDeque`, filled per socket push or per difference. | `updates_receiver.rs:33, 263-270` |
| grammers never calls `account.updateStatus`, so it never sets the Account online. Updates mark nothing read. | grep of `grammers-client-0.11.0/src`, `grammers-mtsender-0.11.0/src` (no `UpdateStatus`) |

Telegram's side ([core.telegram.org/api/updates](https://core.telegram.org/api/updates)):

- Updates go "to an authorized user into the last active connection", once the connection is initialised and an API method has been called. Every Live client calls `users.getUsers` when it opens (`src/tg/grammers.rs:3016-3046`), so ours already receive them.
- For channels and supergroups, Telegram "will usually send" passive updates to members, but "may stop sending updates (or send fewer updates) for some channels/supergroups". Clients are told to poll the ones being viewed with `getChannelDifference`, capped at 10.
- Gaps (pts mismatch, an undecodable update, 15 min without updates) are filled with the difference methods.

Whether an Account looks "online" to its contacts while one of its sessions holds a connection but never calls `account.updateStatus` is **unconfirmed**. Neither [account.updateStatus](https://core.telegram.org/method/account.updateStatus) nor the updates page says. Nothing proposed here changes it: a Live client already keeps its connection open for the idle TTL.

### What this means for tg-mcp's Live clients

- **Unread updates today.** None pile up. `forward_transcriptions` reads every push and drops what isn't a transcription, so the 100-slot channel stays empty and no "updates channel full" warning should appear. The transcription broadcast has 64 slots (`src/tg/transcribe.rs:44-46`). The text of each pushed message does pass through memory briefly, as it does now, and is never kept or logged.
- **Don't use `stream_updates`.** It would issue `getState`/`getDifference` outside the limiter (CLAUDE.md: every Telegram call goes through it, and `FLOOD_WAIT` is honoured). It would hold an unbounded buffer, and it would change the session (update state), so every eviction would re-seal (`src/tg/pool.rs:131-155`). It also needs peers cached for gap resolution. It buys ordered, gap-free delivery, but a waiter doesn't need that: it re-reads history anyway.
- **What a waiter costs per Live client.** No new connection or task: it reuses the open connection, its 60 s pings and the existing forwarding task. The added memory is one small broadcast of `(chat, message id)` pairs, plus the waiting future. Extra Telegram calls are only the re-reads, about 3–4 `getHistory` per 20 s wait (start, hints coalesced, every ~10 s, deadline), all through the limiter's `Default` class. Nothing is marked read: `get_messages` never calls `readHistory`, which is a write (`src/limits.rs:50-56`).
- **Lost connection.** After a `ConnectionClosed`, pushes stop until some request reopens the home DC (above). The waiter's periodic re-read is what reconnects, so a quiet connection drop costs at most one re-read interval of latency.
- **Eviction.** The pool evicts on `last_used ≥ idle TTL` (600 s by default, `src/config.rs:298-303`). `last_used` is touched on every `get_or_open` (`src/tg/pool.rs:88`). A 25 s wait started by a call can't outlive the TTL. `remove` (revocation, `/forget`) and `drain` (shutdown) can still disconnect it mid-wait (`src/tg/pool.rs:103-125`, `src/tg/grammers.rs:476-478` → `Client::disconnect` → `quit`, `grammers-client-0.11.0/src/client/auth.rs:494-496`). The waiter still holds an `Arc<LiveClient>`, whose own copy of the feed's `Sender` keeps the broadcast open. So it sees no `Closed`. It wakes at its next re-read, which then fails with the client's error. The ticket should also wake it from the pool's removal, or accept that error.
- **Restart.** On SIGTERM the server stops MCP streams and drains the pool (`docs/deploy.md:9`). The open `tools/call` gets no result. Because the cursor is the client's `after_id`, its next call simply resumes, and nothing on our side needs remembering.

## MCP: how long a call may block

| Topic | 2025-11-25 (legacy, `initialize`) | 2026-07-28 (current, stateless) |
|---|---|---|
| Timeouts | Senders SHOULD time out; MAY reset on progress; SHOULD enforce a maximum regardless ([lifecycle#timeouts](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle#timeouts)) | Same rule ([cancellation#timeouts](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation#timeouts)); no number in either |
| Progress | `_meta.progressToken` on the request, `notifications/progress` with an increasing `progress` ([progress](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/progress)) | Same; delivered only on that request's own response stream ([progress](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress), [streamable-http](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http) "Request-scoped notifications…") |
| Cancellation over HTTP | `notifications/cancelled`; a dropped stream is not a cancellation | Closing the SSE response stream **is** cancellation; the server MUST treat a disconnect so ([cancellation](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation#transport-specific-cancellation)) |
| Server→client channel | GET stream on the endpoint, resumable with `Last-Event-ID` | GET stream and protocol sessions removed; `Last-Event-ID` not supported ([streamable-http](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)) |
| Resource updates | `resources/subscribe` → `notifications/resources/updated` ([resources](https://modelcontextprotocol.io/specification/2025-11-25/server/resources)) | `subscriptions/listen` with `resourceSubscriptions`: one long-lived SSE response per subscription, acknowledged first, ended by closing it ([subscriptions](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/subscriptions)) |
| Long-running ops | Tasks, experimental, `execution.taskSupport` per tool ([tasks](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/tasks)) | Tasks extension `io.modelcontextprotocol/tasks`, polled with `tasks/get` ([overview](https://modelcontextprotocol.io/extensions/tasks/overview)) |

rmcp 3.9.0, which tg-mcp runs with `StreamableHttpServerConfig::default()` (`src/lib.rs:69-79`):

- It knows both revisions; `LATEST` is 2026-07-28 and `LATEST_WITH_INITIALIZE` is 2025-11-25 (`rmcp-3.9.0/src/model.rs:169-201`). `legacy_session_mode: true` by default serves legacy clients with sessions and 2026-07-28 requests statelessly (`tower.rs:225-232, 337-345`).
- Defaults are `sse_keep_alive: 15 s` and `sse_retry: 3 s` (`tower.rs:337-341`).
- **Legacy session request**: the SSE response goes out at once and carries keep-alives (`tower.rs:2229-2243`).
- **2026-07-28 request**: no headers until the handler's first message. A disconnect before that cancels the handler (`tower.rs:1683-1735`). A disconnect afterwards cancels it through `CancelOnDisconnect` (`tower.rs:2570-2590`).
- `RequestContext.ct` is cancelled on `notifications/cancelled` (`rmcp-3.9.0/src/service.rs:1213-1215`). A waiter should select on it.
- `Peer::notify_progress` exists (`src/service/server.rs:947`), and the request's `progressToken` is in `RequestContext.meta` (`src/model/meta.rs:53-54`). Progress is refused on a `subscriptions/listen` stream (`src/service/server.rs:221-224`).
- `resources/subscribe` is marked legacy-only, and `subscriptions/listen` is modelled (`src/model.rs:2130-2167, 2400`). Tasks live in `src/task_manager.rs`, `src/model/task.rs`.

## Clients

| Client | Tool-call limit | Progress resets it? | Resource subscriptions | Source |
|---|---|---|---|---|
| Claude Code | Wall clock: per-server `timeout` or `MCP_TOOL_TIMEOUT`, default about 28 h. Per-request timer to the first response byte: max(60 s, tool timeout, `MCP_TIMEOUT`). Idle: 5 min for HTTP. Calls past 2 min move to a background task | Wall clock: no. Idle timer: yes | Not mentioned. `list_changed` is handled | [code.claude.com/docs/en/mcp](https://code.claude.com/docs/en/mcp) (sections "Time limits on MCP tool calls", "Automatic backgrounding") |
| claude.ai / Claude Desktop connectors | **240 s per tool call** | Not stated (**unconfirmed**) | **Not supported** | [claude.com/docs/connectors/building](https://claude.com/docs/connectors/building) ("Design within the size and timeout limits", "Decide what the server exposes"); tasks only on some surfaces and plans, on 2026-07-28 ([Claude Code docs, "MCP tasks in cloud sessions and claude.ai chats"](https://code.claude.com/docs/en/mcp)) |
| ChatGPT apps / connectors | **Unconfirmed**: no figure in the Apps SDK docs. Forum reports describe failures on calls longer than about 5 min | Unconfirmed | Unconfirmed | [developers.openai.com/apps-sdk/build/mcp-server](https://developers.openai.com/apps-sdk/build/mcp-server) (no timeout); [community report](https://community.openai.com/t/agentsdk-and-chatgpt-ui-fails-running-time-consuming-mcp-tool-with-typeerror-fetch-failed/1366562) (not primary) |
| Cursor | **Unconfirmed**: cursor.com/docs now redirects to Grok Build's MCP page, which lists Resources as supported and gives no timeout | Unconfirmed | Unconfirmed | [docs.grok.com/build/agents-window/mcp](https://docs.grok.com/build/agents-window/mcp.md) |
| VS Code Copilot | **Unconfirmed**: the MCP pages give no tool timeout | Unconfirmed | Resources are read for MCP Apps only; native servers' resources are not browsed | [code.visualstudio.com/api/extension-guides/ai/mcp](https://code.visualstudio.com/api/extension-guides/ai/mcp) |
| TS SDK v2 (`main` @ `5ee54ee`) and v1.x (@ `3b73021`) | `DEFAULT_REQUEST_TIMEOUT_MSEC = 60_000`; `maxTotalTimeout` unset | Only with `resetTimeoutOnProgress: true` (default `false`) | n/a | `packages/core-internal/src/shared/protocol.ts:113, 128-152`; v1 `src/shared/protocol.ts:106, 127-143` |
| Python SDK v1.x (@ `52e64dd`) | No request timeout unless `read_timeout_seconds` is given. httpx defaults: 30 s connect/write, 300 s read (per read, so SSE keep-alives satisfy it) | No: progress only calls the callback | n/a | `src/mcp/shared/session.py:244-300, 408-415`; `src/mcp/shared/_httpx_utils.py:13-14, 38-60` |

A 20–25 s call fits all of these. Anything past 60 s fails under TS-SDK-based clients that keep the default, whatever progress we send.

## Prior art: chigwell/telegram-mcp

At `e4c737d` (2026-12-07), `telegram_mcp/tools/events.py`. Telethon, one process, the configured accounts always connected:

- `register_incoming_handlers` adds two `NewMessage` handlers per client (`:910-925`). One fills `_pending_msgs`: per Chat, counts and first/last ids of incoming private messages from non-bots. The other appends metadata-only events to a ring `deque(maxlen=TELEGRAM_EVENT_LOG_SIZE, default 2000)`, numbered by a `seq` that resets per process along with a `boot` id (`:270-283, 374-375`).
- `wait_for_new_message(timeout=50, chat_id)` loops on an `asyncio.Event` until `_pending_msgs` has that Chat, then returns the pending Chats (ids, names, counts, `last_message_id`), or `{"event": false, "reason": "timeout"}` (`:934-1003`). It doesn't consume the set; `wait_for_settled_message` does, debouncing bursts.
- `wait_for_events(after_seq, boot, timeout=50)` long-polls the ring, capped at `min(100 s, tool timeout − 5 s)` ("stays under typical proxy request timeouts") (`:276-279, 345-355, 567-660`). A file "feed" mode appends JSONL for an external `tail -f` watcher (`:52-60`).

What carries over: metadata-only events, a short default wait, and returning on timeout so that the caller loops. What doesn't: process-global state and always-connected clients (we have many Accounts, evicted when idle) and a server-side cursor that a restart resets (`boot`). Our `after_id` is a Telegram message id, so it survives anything.

## Risks

| Risk | Handling |
|---|---|
| Eviction or revocation mid-wait | See "Eviction" above. A wait ≤ 25 s ≪ the TTL; removal surfaces as the client's usual error at the next re-read. |
| Server restart or deploy | The call is cut and the client retries with the same `after_id`. Deploy drains for up to 30 s (`docs/deploy.md:9`), longer than a wait. |
| Several MCP sessions per Grant, several Grants per Account | All sessions of one Grant share one Live client (pool keyed by Grant), so one feed serves every waiter. Each Grant has its own Telegram session and gets its own pushes. The re-reads of every waiter of an Account share that Account's limiter. A cap on concurrent waiters per Grant (e.g. 4) bounds the re-reads. |
| Missed pushes (supergroup thinning, a dropped connection, a full channel) | Periodic re-read every ~10 s and at the deadline; correctness never depends on a push. |
| Memory | Per Live client: one bounded broadcast of `(chat, id)` pairs, plus a sleeping future per waiter. An idle Account still holds nothing (ADR-0004). |
| Privacy | Hints carry ids only and are never logged with text. Message content reaches the client only through `get_messages`' normal output. Nothing is stored (CLAUDE.md, ADR-0003). |
| `FLOOD_WAIT` | Every re-read goes through `AccountLimiter`. A flood ends the wait with the usual error, never a retry loop. grammers' own update requests are not used. |
| Proxy and client timeouts | A wait ≤ 25 s is under kamal-proxy's 30 s header timeout for 2026-07-28 requests, and under the 60 s TS SDK and Claude Code per-request timers. |
| Own messages | `get_messages after_id` also returns the Account's own sends. The tool description, or a filter, should say how to wait for the other side only (e.g. skip `out` messages when deciding to return). |

## Proposed next step

One ticket, "get_messages: wait for newer messages":

- `wait` (integer seconds, 1–25) on `get_messages`, only valid together with `after_id` (and `topic`/`thread_of` where those already combine). It is refused otherwise. Not a new tool.
- `forward_transcriptions` becomes a general forwarder. It also publishes `(chat_id, message_id, out)` for `updateNewMessage`, `updateNewChannelMessage`, `updateShortMessage` and `updateShortChatMessage`, plus a marker on `ConnectionClosed` and `MalformedUpdates`, into a per-Live-client `broadcast` of ~64. Nothing else is kept.
- The wait loop:
  1. Read `after_id` and return if there is anything newer from the other side.
  2. Subscribe to the feed before that first read (as `transcribe` does), so nothing slips between the read and the subscribe.
  3. Sleep until whichever comes first: a matching hint, a marker, the ~10 s tick, the deadline, or `RequestContext.ct`.
  4. Read again and repeat.
  5. On the deadline, do one last read, then return the messages (possibly none) and `next_after_id`, plus `waited: true` and the seconds waited.
- If the request carries a `progressToken`, send `notifications/progress` every ~10 s. It is harmless, and it gets headers out early on 2026-07-28.
- Tests use the Fake: a hint wakes the waiter, a missed hint is caught by the tick, the deadline returns empty, cancellation stops it, and pool removal wakes it.
- Acceptance scenario on the Test account (ADR-0009): the Test account calls `get_messages after_id wait 20` while the Peer sends into the shared Chat. The call returns that message in well under 20 s. A second call with no Peer message returns empty after about 20 s. No text appears in the logs.
