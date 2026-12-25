# Scopes are flags; bot tokens are sealed per Grant

Supersedes ADR-0011's nested Scopes and its Consent: Scopes are now independent flags, chosen with checkboxes. ADR-0011's other decisions stand: what `draft` covers, the requests, the old Grants, the refusals and `instructions`, the limits. Decided with the maintainer on #213 (decisions 5 to 8); cut into #218 (Scopes), #219 (bot tokens) and #220 (deploy).

#213 lets the agent deploy and run bots on Telegram Serverless for the user. That needs a permission that is neither Drafts nor sending: deploying a bot changes nothing in the user's Chats, and a user who wants bots may not want the agent to send as them. A fourth rung on ADR-0011's ladder (`read` ⊂ `draft` ⊂ `bots` ⊂ `write`, or `bots` below `draft`) would force one of the two on whoever wants the other.

## Considered Options

- **A longer ladder**, `bots` between `draft` and `write`: a bots user would have to grant Drafts too, and a Drafts user could never have bots without Drafts. Rejected by the maintainer for checkboxes.
- **Bots under `write`**: Serverless needs `write`, so a user who only wants a bot also lets the agent send as them.
- **A token vault per Account**, shared by every connection: one paste for every client, but sealing it would need a key the server holds without a Token (ADR-0003 forbids that) or a user key, which is not in scope.

## Decision

- **Scopes are flags.**
  - `read` is always granted.
  - `draft` (Drafts) and `bots` (deploy and run the bots the user connects) are independent of each other.
  - `write` implies both.
  - `scopes_supported` is `read draft bots write`. A granted `scope` lists `read`, then `write` alone if it is there, otherwise whichever of `draft` and `bots` it has: `read`, `read draft`, `read bots`, `read draft bots`, `read write`.
  - Stored as names (`grants.scopes`), so there is no migration. A build that doesn't know `bots` drops it, which only ever takes access away.
  - A tool's Scope is the router it is declared in; it is listed and callable for exactly the sets that contain that Scope. The bot tools sit under `bots`. A refusal names the flag the connection lacks and the boxes that would grant it.
- **Consent is checkboxes**, one line each on what it allows. Read is shown ticked and disabled. Drafts, Bots and Write are unticked when the page opens, whatever the app asked for. Ticking Write shows Drafts and Bots as included (CSS only; the page runs no script), and the server adds them either way. Bots: "deploy and run the bots you connect on a separate page; nothing in your chats".
- **`TG_MCP_WRITES=drafts|off` also turns `bots` off**, with no separate switch. `drafts`: Read and Drafts are offered, `scopes_supported` is `read draft`, a `bots` asked for or posted is dropped, and Grants with `bots` or `write` work without bots while it is set; a bot tool is neither listed nor callable, refused saying the operator turned bots off. `off`: Read only, as before. A token refresh returns the stored `scope` either way.
- **Bot tokens.**
  - The user pastes a Serverless CLI token on a one-time page, never in the chat.
  - The token is sealed with the Grant's Session key (ADR-0003), with AAD `tg-mcp/bot-token/v1:<grant>:<bot>`.
  - It is erased with the Grant. The one-time link holds the key in memory only, briefly, as Media links do: 15 minutes, at most 3 open per Grant (#219).
  - `GET /get` doesn't say which bot a token is, so a probe run (`POST /run` of `api.getMe()`, which deploys nothing) finds the bot's id: the row key, and how a replace refuses another bot's token.

## Consequences

- Grants stored with `write` reach bots with no new consent. No bot is reachable before its token is pasted.
- Tokens belong to one connection: a second client or a reconnect pastes again. A per-account vault would need a user key, which is not in scope.
- The deploy protocol is undocumented, so bots ship as beta, behind one module, with a daily acceptance run.
- The acceptance test bot lives on the maintainer's real account, the one exception to ADR-0009's "a Test account that holds nothing of value". The harness touches only that bot, through its token, and a guard checks its id.
- Consent has four boxes instead of three radio buttons. Only Read ticked by default keeps "allow" as safe as before; Write's "includes Drafts and Bots" keeps the old top level one click.
