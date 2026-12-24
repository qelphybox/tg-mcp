# tg-mcp

Remote MCP server (streamable HTTP) giving AI clients access to a personal Telegram account: read access now, write tools from v0.2.0 (ADR-0005). Onboarding: `claude mcp add --transport http <name> <url>` → OAuth in the browser → QR login → done. Vocabulary is in `GLOSSARY.md`; decisions in `docs/adr/`.

## Stack

Rust (latest stable), tokio, axum, rmcp (MCP), grammers (Telegram, version pinned exactly), sqlx + SQLite. One binary, one Docker image.

## Commands

- `cargo fmt --all` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo test --workspace`: all three must pass before a commit. The workspace is the server and `acceptance/`, the acceptance harness (ADR-0009): `cargo accept --list`.
- `cargo run`: starts the server; config comes from env vars (see `.env.example`).
- Deploy: push to `main` → Kamal rollout to `https://connector.tgmcp.dev`. Setup, rollback and what a deploy loses: `docs/deploy.md`.
- Landing page: `site/` (static files, no build) → GitHub Pages at `https://tgmcp.dev` on push to `main` (`.github/workflows/pages.yml`). Check it with `node tests/site/landing-check.cjs` (Playwright: widths, requests, buttons, demo, dictionary fallback, no JS); `node tests/site/landing-check.cjs site /ru/` for another language page. Blog: `site/blog/` and `site/ru/blog/`, a post is a folder; adding one, and the lists it must appear in: `docs/blog.md`; check with `node tests/site/blog-check.cjs`.
- Release (for self-hosters): tag `vX.Y.Z` matching `Cargo.toml` → multi-arch image on GHCR + GitHub Release. Checklist: `docs/acceptance.md`.

## Rules that are not visible in the code

- Never log message content, Tokens, Session keys or Telegram sessions. Log ids and sizes only.
- Read tools are read-only (`readOnlyHint: true`). Write tools need the `write` Scope (`save_draft`: `draft`; ADR-0011), go through the writes budget, Send cap and duplicate guard, and never forward or touch anything on ADR-0010's never-list. Every tool has bounded input/output schemas and a capped response size.
- Telegram's `FLOOD_WAIT` is honoured, never retried around.
- The Session key is never persisted in plaintext (ADR-0003). Anything that would need it without a Token is a design bug.
- Repo artifacts (code, comments, issues, docs) are in English.
- A feature is done when its acceptance scenario passes on the Test account (ADR-0009). A change to a tool, the Login flow or Consent adds or updates its scenario, and you run it while building, not only at the end: `cargo accept <id>` locally, the `acceptance` workflow from a cloud session; debug against what it reports until PASS. `/accept` has the steps. A `docs/acceptance.md` section moves into a scenario when its feature is touched.
- Acceptance runs only against the Test account. Never use a Telegram connector attached to your own session (e.g. `mcp__Telegram__*`) to check a feature: it is the maintainer's real Account.

## Agent skills

Matt Pocock's skills are vendored in `.claude/skills/` (engineering + productivity, MIT). Start a change with `/grill-with-docs`, then `/to-spec` → `/to-tickets` → `/implement` (which drives `/tdd` and `/code-review`) → `/accept` (the feature on the Test account, ADR-0009).

### Issue tracker

GitHub Issues in `qelphybox/tg-mcp` (`gh` locally, GitHub MCP tools in cloud sessions). See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` + `docs/adr/` at the repo root. See `docs/agents/domain.md`.
