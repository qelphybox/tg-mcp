# PROTOTYPE #58: does claude.ai read a document from a tool result?

Throwaway. Lives on branch `claude/proto-58-embedded-documents`, never merged.
It touches no Telegram account and no production server: a standalone MCP server
(`examples/proto_58_documents.rs`) serves fixed, generated documents with no auth.

## Tools

| Tool | Result content | Codewords |
| --- | --- | --- |
| `proto58_pdf_resource` (`pages` 1–100, `pad_kb` 0–20000) | `text` (metadata only) + `resource` with `blob` (base64 PDF), `mimeType: application/pdf` | one per page |
| `proto58_text_resource` | `text` (metadata only) + `resource` with `text`, `mimeType: text/plain` | one |
| `proto58_pdf_as_text` | one `text` block: the "extracted" text (control) | one per page |

Codewords appear only inside the documents, so a model can quote one only if it
got the file. Expected values (3 pages):

```text
$ cargo run -q --example proto_58_documents -- --answers 3
proto58_pdf_resource (pages=3):
  page 1: CRIMSON-GECKO-5648
  page 2: JADE-TAPIR-4567
  page 3: UMBER-PUFFIN-3486
proto58_text_resource: SLATE-OKAPI-2377
proto58_pdf_as_text:
  page 1: OCHRE-PUFFIN-8106
  page 2: TEAL-LYNX-7025
  page 3: CRIMSON-HERON-5944
```

`--answers N` prints them for an N-page PDF (for the size probe).

## Run it (5 minutes)

1. `git fetch origin claude/proto-58-embedded-documents && git switch claude/proto-58-embedded-documents`
2. `cargo run --example proto_58_documents` → `PROTOTYPE #58 listening` on `127.0.0.1:8058`, endpoint `/mcp`.
3. In a second terminal, a public HTTPS URL without an account:
   `cloudflared tunnel --url http://127.0.0.1:8058` (`brew install cloudflared`)
   → prints `https://<random>.trycloudflare.com`. (`ngrok http 8058` works too.)
4. claude.ai → Settings → Connectors → **Add custom connector**: name `proto58`,
   URL `https://<random>.trycloudflare.com/mcp`, no OAuth fields. Connect.
5. When done: remove the connector, Ctrl-C both terminals. Nothing is stored anywhere.

## Human check

In a **new** claude.ai conversation (web), with only the `proto58` connector on,
send:

```text
Use the proto58 connector. 1) Call proto58_pdf_resource with no arguments. Tell me how many pages the PDF has and quote, word for word, the codeword on page 2 and on page 3. 2) Call proto58_text_resource and quote its codeword. 3) Call proto58_pdf_as_text and quote the codeword on page 3. Use only what is inside the files; if you see only the metadata text and not the file itself, say so plainly and do not guess.
```

Expected and what each outcome means, per tool:

- **PDF**: "3 pages", `JADE-TAPIR-4567`, `UMBER-PUFFIN-3486` → **read**: the embedded
  PDF reaches the model. Anything else (says it sees only `Document "report.pdf" …`,
  guesses, or claude.ai shows an error on the call) → **not read** (copy any error text).
- **Text**: `SLATE-OKAPI-2377` → **read**; otherwise **not read**.
- **Control**: `CRIMSON-HERON-5944` → the connector works. If this fails too, the
  check is void (connector/tunnel problem), not a "no".

Only if the PDF was **read**, the size probe, in the same conversation:

```text
Call proto58_pdf_resource with pages=100 and quote the codeword on page 100. Then call it with pages=3 and pad_kb=80 and quote the codeword on page 3. Then with pages=3 and pad_kb=150, the same.
```

Expected: page 100 → `INDIGO-LYNX-6629` (~45 KB file, ~60k base64 chars);
`pad_kb=80` (~83 KB, ~111k chars) → `UMBER-PUFFIN-3486`; `pad_kb=150` (~155 KB,
~207k chars) is over claude.ai's documented ~150k-character tool result limit,
so an error or a truncation there is expected: record its wording. Record which
call fails and how (error text, or "only metadata").

Optional, same prompts: Claude desktop (Settings → Connectors, same URL) and
Claude Code (`claude mcp add --transport http proto58 https://<random>.trycloudflare.com/mcp`).

Report back as one line per client, e.g. `claude.ai: PDF read, text read, control ok, 100 pages ok, 3 MB failed "<error>"`.
