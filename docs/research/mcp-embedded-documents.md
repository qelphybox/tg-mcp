# Documents in MCP tool results: what Anthropic's clients pass to the model

Research for #58 (`get_media` handing a PDF / `.txt` / `.csv` / `.md` to clients without a shell). Read on 2026-12-07. Sources are primary (spec, Anthropic docs, SDK source) unless marked **report**: a GitHub issue is what one user observed, not documented behaviour.

## Question

When `CallToolResult.content` carries an embedded resource, either binary (`{"type":"resource","resource":{"uri","mimeType":"application/pdf","blob":"<base64>"}}`) or text (`"text"` instead of `"blob"`), do claude.ai (web, desktop, mobile), Claude Code and the Claude API pass it to the model, and in what form? Or should the server extract the text itself?

## Short answer

- The MCP spec allows embedded resources in tool results but says nothing about what a client does with them, and sets no size limit.
- The Claude API can take a PDF or plain text as a `document` block inside a `tool_result`. Anthropic's own SDK helpers turn an MCP embedded resource into exactly that: a PDF blob becomes a base64 PDF `document`, and `text/*` becomes a plain-text `document`.
- No Anthropic doc says what claude.ai, Desktop, mobile or Claude Code do with an embedded resource in a tool result. The connector docs list only "text and image-based tool results" as supported.
- Reports say a **PDF blob does not reach the model** in any Anthropic client today. claude.ai and Desktop custom connectors reject the result (`-32602 invalid_union`). Claude Code saves the blob to disk and shows the model a placeholder with the path; a maintainer confirmed this. The only route Anthropic documents for returning a file from a connector is the beta file-transfer extension, and custom connectors added by URL can't use it.
- For tg-mcp, **server-side text extraction returned as `text` content** is the only path documented to work in every client. A `text/*` embedded resource with `text` is a plausible second option, but only a live test can confirm it.

## Findings per source

### MCP specification

- 2025-06-18, 2025-11-25 and 2026-07-28 all define the same five unstructured content types for a tool result: text, image, audio, resource links and embedded resources ([2025-06-18](https://modelcontextprotocol.io/specification/2025-06-18/server/tools#tool-result), [2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#tool-result), [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#tool-result)).
- Embedded resources: "Resources **MAY** be embedded to provide additional context or data … Servers that use embedded resources **SHOULD** implement the `resources` capability". The only example is a text resource (`"text"`). Binary contents use `blob`, per `BlobResourceContents` in the schema ([2025-11-25 tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#embedded-resources), [schema](https://modelcontextprotocol.io/specification/2025-11-25/schema#blobresourcecontents)).
- Every content type can carry `annotations` (`audience`, `priority`, `lastModified`) ([2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#tool-result)).
- On what a client does with the result, the spec says only "Client->>LLM: Process result" in the message flow, and that clients **SHOULD** "Validate tool results before passing to LLM" ([2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#security-considerations)). It does not require a client to forward any particular content type to the model.
- The spec gives no size limit or guidance for tool results or blobs. None of the three revisions above mentions one.

### Claude API (Messages)

- A `tool_result`'s `content` "can use the `text`, `image`, `document`, or `search_result` types". The page's example has a plain-text `document` (`source.type: "text"`, `media_type: "text/plain"`) inside a `tool_result` ([handle tool calls](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls)).
- The TypeScript SDK types agree: `ToolResultBlockParam.content` is a string or an array of `TextBlockParam | ImageBlockParam | SearchResultBlockParam | DocumentBlockParam | …` ([messages.ts](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/resources/messages/messages.ts#L6213-L6222)).
- Since when: the SDK changelog has "**api:** adds support for Documents in tool results" in 0.62.0 (2025-09-10) ([CHANGELOG](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/CHANGELOG.md#L2298)).
- PDF limits: 128 MB per request on the first-party API, and 600 pages per request (100 when the context window is under 1M tokens). Both limits apply to the whole request. Each page costs about 1,500–3,000 text tokens plus at most 1,568 image tokens ([PDF support](https://platform.claude.com/docs/en/build-with-claude/pdf-support)).
- Plain text: ".txt, .csv, or .md can be used directly in document blocks" (via the Files API as `text/plain`); .xlsx and .docx can't ([PDF support](https://platform.claude.com/docs/en/build-with-claude/pdf-support)).
- Request size: Messages 128 MB; partner platforms are lower (Bedrock 20 MB, Google-managed 30 MB, others 32 MB) ([API overview](https://platform.claude.com/docs/en/api/overview#request-size-limits)).

### Claude API MCP connector (`mcp_servers`)

- Beta header `mcp-client-2025-11-20` (or `mcp-client-2026-09-15`). "Of the feature set of the MCP specification, only tool calls are currently supported" ([MCP connector](https://platform.claude.com/docs/en/agents-and-tools/mcp-connector#limitations)).
- The `mcp_tool_result` block is documented only with a `text` item. The page lists no supported content types and does not mention resources, images or documents in tool results ([MCP connector](https://platform.claude.com/docs/en/agents-and-tools/mcp-connector#response-content-types)).
- **Report**: the connector replaces an MCP `image` with the text `[MCP tool returned an image (format: image/png) but the Anthropic API doesn't currently support image responses]`, and a `resource_link` with `[MCP tool returned content of type 'ResourceLink' which is not currently supported by the Anthropic API]`. Embedded resources weren't tested. The issue is open with no maintainer reply ([claude-ai-mcp#969](https://github.com/anthropics/claude-ai-mcp/issues/969)).

### Anthropic SDK helpers (client-side MCP)

The docs describe `mcpTools`, `mcpResourceToContent` and `mcpResourceToFile` (`@anthropic-ai/sdk/helpers/beta/mcp`, `anthropic.lib.tools.mcp`). They fail with `UnsupportedMCPValueError` on "unsupported content types, MIME types, or resource links" ([MCP connector, client-side helpers](https://platform.claude.com/docs/en/agents-and-tools/mcp-connector#client-side-mcp-helpers)). The TypeScript source:

- `mcpTool(...).run` maps every item of a `tools/call` result through `mcpContent`, and the result becomes the `tool_result` content ([mcp.ts L241-L264](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L241-L264)).
- `case 'resource'` goes to `mcpResourceContentToContentBlock`; `resource_link` and `audio` throw `Unsupported MCP content type` ([L441-L446](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L441-L446)).
- PDF: `if (mimeType === 'application/pdf')` and `blob` is present, it returns `{ type: 'document', source: { type: 'base64', data: resourceContent.blob, media_type: 'application/pdf' } }`. A PDF given as `text` throws `PDF resource must have blob data, not text` ([L487-L505](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L487-L505)).
- Text: `if (!mimeType || mimeType.startsWith('text/'))`, it returns a `document` with a plain-text source. A `blob` is base64-decoded as UTF-8, and `media_type` is always `text/plain` ([L507-L516](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L507-L516), [L585-L588](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L585-L588)). So `text/csv` and `text/markdown` work; `application/json` throws.
- Images (jpeg/png/gif/webp, blob only) become an `image` block; any other MIME type throws `Unsupported MIME type` ([L467-L485](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L467-L485), [L518-L520](https://github.com/anthropics/anthropic-sdk-typescript/blob/e7377450c8096f3e2783419bc7e186348ac20adb/src/helpers/beta/mcp.ts#L518-L520)).
- The Python helper has the same rules ([mcp.py L189-L227](https://github.com/anthropics/anthropic-sdk-python/blob/c7000d81a2ebb2c449b4b46d4aa70718e1ee5df5/src/anthropic/lib/tools/mcp.py#L189-L227)).

This is the closest thing to an official mapping, but it is SDK code for developers' own agents. Nothing says claude.ai or Claude Code use it.

### claude.ai, Desktop and mobile (custom connectors)

- Connectors run on one infrastructure for claude.ai, Desktop, mobile, Cowork and Claude Code. The server can expose "Text and image-based tool results" and "Text and binary resources" ([Build an MCP server for Claude](https://claude.com/docs/connectors/building.md)). Embedded resources in tool results are neither listed nor excluded. Binary resources are listed as a resource feature (`resources/read`), not a tool-result feature.
- Maximum tool result size: about 150,000 characters on claude.ai and Desktop; 25,000 tokens (`MAX_MCP_OUTPUT_TOKENS`) in Claude Code. Tool call timeout: 240 s on claude.ai and Desktop ([same page](https://claude.com/docs/connectors/building.md#design-within-the-size-and-timeout-limits)). Derived: base64 grows bytes by 4/3, so a PDF over about 110 KB already exceeds 150,000 characters as a blob.
- File transfers (beta, extension `io.modelcontextprotocol/files`) are the documented way for a tool to return a file. The result's `_meta` gives a download target URL, and Anthropic's servers fetch the file. It requires a Connectors Directory listing, MCP revision 2026-07-28 and hosts Anthropic has approved. "Adding your server by URL doesn't link the connector to your listing. If a connector isn't linked, Claude sends it no files and removes any files from its tools' results" ([files](https://claude.com/docs/connectors/building/files.md#requirements-for-file-transfers)). The help center also says custom connectors can't use file transfers ([help center](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp)). The docs don't say what the model sees of a downloaded file.
- Not documented: whether a claude.ai, Desktop or mobile client forwards an embedded resource (blob or text) to the model, and in what form.
- **Reports** (none has a maintainer explanation):
  - A PDF `blob` from a custom connector fails with `MCP error -32602: Invalid tools/call result … invalid_union`; "`blob` is missing and `_meta` is `null`" by validation time. Seen with Google's own Cloud Storage MCP server, on claude.ai chat and the Claude Code desktop app. Open ([claude-ai-mcp#1086](https://github.com/anthropics/claude-ai-mcp/issues/1086)).
  - Same failure on Desktop (`client=Anthropic/ClaudeAI/1.0.0`), while `claude-code/2.1.273` accepts the payload. Others report the same for xlsx/pdf/docx, with PNG and text/plain working. Closed as completed on 2026-10-06 with no comment or fix reference ([claude-code#94746](https://github.com/anthropics/claude-code/issues/94746)). Similar reports, closed by the stale bot: [#93946](https://github.com/anthropics/claude-code/issues/93946), [#72621](https://github.com/anthropics/claude-code/issues/72621), [#86797](https://github.com/anthropics/claude-code/issues/86797) (Slack PDF ≥ ~5 MB).
  - A `text/csv` blob on claude.ai web gave "The tool returned an image in an unsupported format". Open ([claude-ai-mcp#536](https://github.com/anthropics/claude-ai-mcp/issues/536)).
  - GitHub's `get_file_contents` returns file bodies as an embedded resource. On claude.ai the body reaches the model in text mode, but in voice mode it becomes `[non-text content: resource]`. This is indirect evidence that **text** embedded resources work in normal chat. Open ([claude-ai-mcp#972](https://github.com/anthropics/claude-ai-mcp/issues/972)).
  - Desktop doesn't show embedded resources as artifacts. Open ([claude-ai-mcp#287](https://github.com/anthropics/claude-ai-mcp/issues/287)).

### Claude Code

- Output limits: a warning above 10,000 tokens, a default maximum of 25,000 tokens (`MAX_MCP_OUTPUT_TOKENS`), and a 50,000-character threshold for text without `anthropic/maxResultSizeChars`. Over the limit, "a successful result with no image content" goes to a file under `~/.claude/projects/…/tool-results` and the model gets the path ([Claude Code MCP](https://code.claude.com/docs/en/mcp#mcp-output-limits-and-warnings)).
- Images: "When an MCP tool returns a PNG, JPEG, GIF, or WebP image, Claude sees the image inline"; the original bytes are also saved to a file ([same page](https://code.claude.com/docs/en/mcp#images-in-tool-results)).
- `@server:uri` resource mentions are "automatically fetched and included as attachments" ([same page](https://code.claude.com/docs/en/mcp#use-mcp-resources)). That is for resources the user mentions, not tool results.
- Not documented: embedded resources or PDFs in tool results.
- **Report, confirmed by a maintainer**: a PDF `blob` in an embedded resource is saved to disk and the model sees `[Resource from <server> at …] Binary content (application/pdf, <size>) saved to <path>`. @bcherny (2026-08-17): image blobs are forwarded as image blocks; "PDFs, audio, and other binary types are still saved to disk with a placeholder line, so the request for `document`/audio forwarding is a real gap." The issue is closed by the stale bot as not planned ([claude-code#72271](https://github.com/anthropics/claude-code/issues/72271)). In a cloud session or any shell-capable Claude Code, the model can then read the file with its `Read` tool. Clients without a shell can't. tg-mcp's existing `get_media` `download` covers that case.
- **Report**: `resource_link` is dropped, and PDF blobs from `resources/read` are ignored (v2.1.117). Closed by the stale bot ([claude-code#53453](https://github.com/anthropics/claude-code/issues/53453)).

## Limits

| Limit | Value | Applies to | Source |
|---|---|---|---|
| Tool result size | ~150,000 characters | claude.ai, Desktop (connectors) | [building](https://claude.com/docs/connectors/building.md#design-within-the-size-and-timeout-limits) |
| Tool call timeout | 240 s | claude.ai, Desktop | same |
| Tool output, default max | 25,000 tokens (`MAX_MCP_OUTPUT_TOKENS`) | Claude Code | [Claude Code MCP](https://code.claude.com/docs/en/mcp#mcp-output-limits-and-warnings) |
| Tool output warning | 10,000 tokens | Claude Code | same |
| Text result spilled to file | > 50,000 characters (no `anthropic/maxResultSizeChars`) | Claude Code | same |
| Request size | 128 MB (Bedrock 20 MB, Google-managed 30 MB, other Anthropic-operated 32 MB) | Claude API | [API overview](https://platform.claude.com/docs/en/api/overview#request-size-limits) |
| PDF pages per request | 600 (100 if context < 1M tokens) | Claude API | [PDF support](https://platform.claude.com/docs/en/build-with-claude/pdf-support) |
| Tokens per PDF page | ~1,500–3,000 text + ≤ 1,568 image | Claude API | same |
| File-transfer response | < 1,000,000 bytes (bytes at the target don't count); 10 files per download result | Directory connectors with file transfers | [files](https://claude.com/docs/connectors/building/files.md#limits-on-file-transfers) |
| MCP spec | none stated | all | [2025-11-25 tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) |

## Open questions (only a live test can answer)

1. claude.ai web, Desktop and mobile: does a `text/plain` / `text/csv` / `text/markdown` embedded resource with `text` reach the model, and as what: a document, inline text, or dropped? #972 suggests it does on the web, but that is a report about another server.
2. Same clients: is the PDF `blob` rejection (#1086) still current? #94746 was closed as completed with no explanation. If a blob passes now, does the model get a `document` block or a placeholder?
3. Claude Code: does a `text/*` embedded resource with `text` reach the model inline, or is it saved to disk like a blob (#72271 covers only binary)?
4. Mobile (iOS/Android) behaviour: nothing is documented and nothing has been reported, beyond #972's voice mode.
5. Does an embedded resource count toward the ~150,000-character limit in base64 form? That's likely but not stated. And what happens over the limit on claude.ai: truncation, an error, or a file?
6. A test should check what the model actually sees, not only that the call succeeds: put a marker string in page 2 of a PDF and in the last line of a CSV, then ask the model to quote it. That is the method #969 used.
