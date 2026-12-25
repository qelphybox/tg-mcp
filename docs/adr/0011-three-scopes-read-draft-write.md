# Three Scopes: read, draft, write

> **Superseded in part by [ADR-0012](0012-scopes-are-flags-bot-tokens-sealed-per-grant.md)**: Scopes are independent flags (`read` always, `draft` and `bots` independent, `write` implying both), not nested levels, and Consent is checkboxes, not radio buttons. The other decisions below stand.

Supersedes ADR-0010's two Scopes: a Grant now has one of three nested levels, `read` ⊂ `draft` ⊂ `write`. ADR-0010's other decisions stand: no reach rule (`write` reaches any Chat a tool can name), the never-list, the limits, Consent without a Chat picker. Grilled with the maintainer on #193.

ADR-0010 considered three Scopes and rejected them for a simpler Consent, and named the cost: "Users who wanted Drafts and nothing else now grant `write`, or stay read-only." An early adopter pays it: their agent puts replies into Drafts and a person reviews and sends them. With only `write`, that agent also gets `send_message`, `react`, `mark_read` and every write tool to come, and a prompt-injected message can make it send. A line in the agent's prompt or a per-tool setting in the client is a convention; only the server can guarantee "never sends". Their Grant, stored with `draft` before 0.5.0, also became read-only on upgrade.

## Considered Options

- **A flag under Write** ("Drafts only", a `write` Grant limited to `save_draft`): three states on Consent all the same, and a Scope in all but name that `scopes_supported` and the token's `scope` can't show.
- **Client annotations and docs only** (`destructiveHint`, `openWorldHint`, per-tool approval in each client): nothing enforced; clients that call tools without asking (claude.ai's Research mode, auto-approve) still send.
- **Nothing on the server**, the client's per-tool settings as the answer: the same, with no help.

## Decision

- **Scopes.** Three, nested: `read` ⊂ `draft` ⊂ `write`. `read`: every tool that only fetches data. `draft`: `read` plus `save_draft`, so nothing others can see happens in the user's name. `write`: every tool, `save_draft` included. A tool's Scope is met by its own level or any above it. `scopes_supported` is `read draft write`; a granted `scope` is `read`, `read draft` or `read write` (`write` implies `draft` and doesn't list it, so a 0.5.0 `read write` Grant reads the same).
- **What `draft` covers.** Only `save_draft`. `react`, `mark_read` and the quiet writes to come (#93: archive, mute, folders) stay in `write`: they act in the user's name or change the Account, and `draft` promises one thing. A new write tool is `write` unless it only writes Drafts.
- **Requests.** `/authorize` accepts `read`, `draft` and `write`; `send` and `organize` stay legacy names that mean `write`, as in 0.5.0. Any other name is `invalid_scope`.
- **Consent.** Three radio buttons, Read only / Drafts / Write, one line each on what it allows. Read only is selected when the page opens, and nothing above it is preselected whatever the client asked for: clients ask for every advertised Scope by default. `read` stays the floor.
- **Old Grants,** read from the stored `scope` string, no migration. Stored with `draft` before 0.5.0 (`read draft`, `read draft send`, `read draft send organize`…): `draft`, less than they had, never more. Stored with `send` or `organize` and no `draft`: read-only and told to connect again, as in 0.5.0. `read write` and `read`: unchanged.
- **Refusals and `instructions`.** A tool outside the Grant's level is neither listed nor callable. A write tool called under `draft` is refused saying the connection is drafts-only and that writing needs a new connection with Write. The `instructions` name the level.
- **Operator switch.** `TG_MCP_WRITES` is `on` (default), `drafts` or `off`. `drafts`: `scopes_supported` is `read draft`, Consent offers two levels, `write` asked for gets `draft`, and existing `write` Grants work as `draft` while it is set, their send tools answering that the operator allows Drafts only. `off`: read-only, Drafts included; existing `draft` and `write` Grants work as `read` while it is set. The stored Grants keep their Scopes either way, and the startup log names the value.
- **Limits.** `save_draft` spends the shared Writes budget under `draft` and `write` alike: the budget protects the Account from Telegram's limits, and a Draft is still a write to the Account. `FLOOD_WAIT` is honoured as everywhere.

## Consequences

- Consent has three choices again, the cost ADR-0010 avoided. Read only as the default and one line per level keep it to one decision: how far may it go.
- A drafts-only agent can still read everything and put text in any Chat's message field, replacing a Draft the user was typing; it can't make anything leave the Account. The residual risk of ADR-0010 applies to `write` Grants only.
- The early adopter's pre-0.5.0 Grant writes Drafts again without reconnecting. Grants that had `send` alone stay read-only: their users chose sending, and `draft` would be a different choice made for them.
- Per-chat limits of any kind stay out (ADR-0010: no reach rule).
