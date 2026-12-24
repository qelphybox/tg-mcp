# Two Scopes: read and write

> The two Scopes are superseded by ADR-0011: three nested Scopes, `read`, `draft` and `write`, with `draft` covering `save_draft` alone, Grants stored with `draft` before 0.5.0 coming back as `draft`, and `TG_MCP_WRITES=drafts`. The rest stands: no reach rule, the never-list, the limits, Consent without a Chat picker.

Supersedes what ADR-0005 still held after ADR-0008: the `draft`, `send` and `organize` Scopes, the Send allow-list and its sealed blob, and the plan of the access-rules map (#81) to grow them into per-Scope Chat allow-lists, per-kind-of-action switches, data-flow rules and budgets per kind. A Grant now has one of two Scopes: `read`, or `read write`. Every tool falls into exactly one: `read` if it only fetches data, `write` if it changes anything in Telegram. With `write`, an AI client may use every write tool there is, in any Chat a tool can name. The user decides one thing at Consent: may it write, yes or no.

ADR-0008 already moved the per-call decision to the MCP client. What stayed on our side was a list of Chats the user picked at Consent, and the map would have turned it into a matrix of Chats × kinds of action. Nobody fills in a matrix well on a login page: a long list ends up either "everything" or the three Chats that came to mind, and either way the Consent screen, the sealed list, its picker's Telegram calls and every write tool's check cost more than they protect. Two Scopes are what a user can actually decide, and what every MCP client already shows as one checkbox.

## Considered Options

- Keep the Send allow-list, drop only the map's growth: the Consent picker (folders, recent Chats, search, its Telegram budget), the sealed blob and the per-tool check stay for one list most users would fill with "all of them".
- Three Scopes, `read`, `draft`, `write`: Drafts are safe (the user presses send), but a third choice brings back the "what does each box mean" problem for a case few users pick. A write Grant can still be asked to only use `save_draft`.
- The map as charted (#85–#91): the most control, the most Consent screen, and every new tool waits on its catalogue entry.

## Decision

- **Scopes.** `read` (always) and `write`. `scopes_supported` is `read write`. A Grant's Scopes are fixed when it is created; changing them means connecting again.
- **What `write` covers.** Every tool that changes anything in Telegram (not read-only): today `save_draft`, `send_message`, `react`, `mark_read`; later edit and delete of the Account's own messages, pins, scheduled messages and the `organize` tools (#93–#95). A new write tool needs no new Scope or Consent change.
- **Where `write` reaches.** Any Chat a tool can name: the server adds no rule of its own about which Chats; Telegram's own rules (privacy settings, membership, slow mode, `PEER_FLOOD`) decide, and their refusals are reported as they are today. That includes users the Account has no dialog with, such as a group's members.
- **Never, whatever the Scope:** forwarding; group administration; joining or leaving Chats; contacts, profile and privacy; other sessions, Cloud password, phone number, account deletion, logging in to sites with the Account (`acceptUrlAuth`), Takeout; bot inline buttons and Mini Apps; payments (no `allow_paid_stars`); secret chats.
- **Limits stay as they are:** the Writes budget, the Send cap, the duplicate guard, `FLOOD_WAIT` honoured and never retried, text only, write logs with ids only. Tool annotations stay (`send_message` destructive and open-world, `react` and `mark_read` open-world).
- **Consent.** One switch, "Allow it to write", off when the page opens, whatever the client asked for: clients ask for every advertised Scope by default. No Chat picker, so Consent asks Telegram nothing.
- **Requests.** `/authorize` accepts `read` and `write`, and the old names `draft`, `send` and `organize` as asking for `write`, so a client with cached metadata isn't refused with `invalid_scope`. Any other name is still `invalid_scope`.
- **Grants from before this.** A Grant stored with `draft`, `send` or `organize` is read-only from now on: it never gains access its user didn't give (a Send allow-list of three Chats does not become every Chat). Its write tools are not listed; calling one is an error saying to connect again to write, and its `instructions` say the same. Its sealed Send allow-list is no longer read.
- **Operator switch.** `TG_MCP_WRITES=off` makes an instance read-only: `scopes_supported` is `read`, Consent doesn't offer writing, `write` asked for grants `read`, and existing write Grants are read-only while it is off, their write tools answering that the server's operator turned writing off. `connector.tgmcp.dev` runs with writing on.

## Consequences

- **Residual risk, larger than ADR-0008's and accepted.** Every message the agent reads is attacker-controlled input. ADR-0008 bounded the result with the Send allow-list; now one crafted message in any Chat can try to make the agent write in any other Chat it can name: a colleague, family, a work group, or strangers from a group's member list. What stands between them: the MCP client's approval (which some clients skip: claude.ai's Research mode, auto-approve settings), the Writes budget (20 per 10 minutes), the Send cap (5 per Chat a minute), the duplicate guard, text only and never forwarding. A user who doesn't accept that connects read-only.
- **The Account's standing with Telegram is at stake too.** Messages to people without a dialog are what Telegram's anti-spam acts on: a few reports can limit the Account (`PEER_FLOOD`, messages only to mutual contacts) for days, or worse. An earlier draft of this ADR kept ADR-0005's "only Chats with an existing dialog" for that reason; it was dropped to keep the split exactly "fetches data" / "changes something", with the Writes budget as the only brake.
- The access-rules map (#81) and its open questions (#85–#88, #90, #91) close. The journal (#89) stays an idea: with no list it is the only after-the-fact view, but it gates nothing.
- Code goes away: the Send allow-list, its seal and format versions, the Consent pickers and their Telegram budget, the per-tool allow-list check. `grants.send_allow_list` is no longer written or read; dropping the column is optional.
- Users who wanted Drafts and nothing else now grant `write`, or stay read-only.
- ADR-0003 loses its second sealed blob: the Session key seals only the Telegram session.
