# Security and recovery

For implementation reviews, see the [threat model](THREAT_MODEL.md). For profile changes, see [storage and migrations](STORAGE.md).

## What leaves the device?

**Model catalog:** official releases check `raw.githubusercontent.com/ostaver/utter-harness/catalog-v1` daily over HTTPS, without redirects, provider credentials, chat data or profile identifiers. Set `UTTER_DISABLE_CATALOG_UPDATES=1` in the launching environment to disable checks. This is separate from app updates. The repository is the trust root: the SHA-256 in its index checks integrity, not independent publisher identity. Only bounded, validated metadata for compiled providers is accepted. The active catalog stays fixed until restart.

Attachment extraction and book indexing run locally. Sending a turn can send the system prompt (including `<session_context>`, verified MCP server `initialize.instructions`, workspace `<project_context>` files such as `AGENTS.md`/`RULES.md` from active trusted folders, lightweight `<available_skills>` metadata when Agent Harness is enabled, and any `<on_demand_context>` pulled when the user mentions a local skill or integration such as Aside), chat history or summaries, extracted text, images and raw tool results to the selected provider. Book Study may send the entire text. Book Scout can send the query and chapter map; `/compact` sends earlier context for summarization. Opening **Settings → Usage** can send read-only quota/balance checks to all connected official endpoints that support them. `/usage` and Details check only the chat’s provider. Supported endpoints: ChatGPT/Codex WHAM (`GET https://chatgpt.com/backend-api/wham/usage` with the stored OAuth access token and `chatgpt-account-id` header), OpenRouter (`/api/v1/key`), DeepSeek (`/user/balance`), Moonshot (`.ai` or `.cn` `/v1/users/me/balance`), Z.ai (`/api/monitor/usage/quota/limit` with raw key in `Authorization`), or MiniMax (`/v1/token_plan/remains`); ChatGPT/Codex usage also links out to `https://chatgpt.com/settings/usage` in the browser. Custom hosts, local runtimes, and other API-key providers are never probed; their limits appear only when returned in chat response headers. Cached snapshots stay in `quota-cache.json` under opaque SHA-256 scopes with no credentials or emails. The 53-week activity heatmap is computed locally from saved chats. Retrying with another provider can share prior context with it. Check the [provider and endpoint](BACKEND.md) before sending sensitive material.

Web search and page fetching are always enabled for chats (no trusted folder required). Search queries and fetched URLs can contact configured search backends (OpenAI hosted search in ChatGPT mode, optional search/grounded provider keys in `.env`, a user-configured SearXNG endpoint, or keyless DuckDuckGo, Bing RSS and Wikipedia) and public `http`/`https` hosts. Signing in with ChatGPT can also authorize cross-provider OpenAI search side-calls when chatting with an API-key model. `web_fetch` enforces SSRF checks (blocking `localhost`, `.local`/`.internal`, loopback, RFC1918 private, link-local/metadata and CGNAT IPs with DNS pinning on every redirect hop), rejects URL credentials, caps compressed and decompressed bodies, classifies anti-bot challenges without attempting bypasses, and returns fetched page content as untrusted tool output. Explicit `Deny` or `Ask` permission rules for `web_search` or `web_fetch` are still honored.

[Predictive Typing](BACKEND.md#next-message-predictions) can resend that same context plus the answer to the same provider after a turn. Disable **Predictive Typing** in Settings → General to avoid this extra request. Offered text is untrusted, saved locally and included in JSON exports. Review it before sending. Chat Starters do not use these offers.

Use HTTPS for remote providers. [Settings keys](../src/models.rs) are bound to scheme, host and effective port, **not** URL path. Clearing a saved key can reactivate an environment key for the same origin. The [HTTP client](../src/api.rs) does not follow redirects.

Each saved API connection has a separate key, even on the same host. Removing a connection deletes its saved key on a successful save, not an environment variable or a key already held by a running request. Switching a chat can share its earlier messages with the new provider on the next send. The new-chat default does not redirect saved chat selections. See [multiple connections](BACKEND.md#provider-contract).

[Goals](HARNESS.md#goals) can send additional requests without further prompts, including a planning request and separate reviews of the objective, criteria, recent answers, tool results and diff excerpts. A custom verifier uses the same provider endpoint. Goal state and evidence are saved in plaintext with the chat and included in JSON exports. Imports discard goal controls. Stop or pause before switching away if you do not want work to continue.

**App updates** ([updater.rs](../src/updater.rs)) run only when you click **Check for updates** or **Update & restart** in **Settings → General**. Update requests never send provider keys or OAuth tokens, allow only HTTPS GitHub release hosts (`api.github.com`, `github.com`, `*.githubusercontent.com`, verified on every redirect hop), cap response sizes, and verify the downloaded archive against the release’s companion `*-SHA256SUMS.txt` before extracting or replacing the installed binary or macOS `.app` bundle. Replaced binaries relaunch only after state flushes complete and `profile.lock` is released.

## Treat content as untrusted

- Documents, imported chats, model replies and tool output can contain misleading instructions. Review links and code. Attached images travel out-of-band in structured `ModelMessage.images` rather than in-band prompt tags, so text content cannot spoof or strip image payloads. Code-block [Preview](../src/ui/markdown.rs) opens temporary HTML or SVG files in the system handler, not a sandbox; they may run scripts or contact external sites. Conversation Markdown preview from the tab context menu escapes raw HTML, neutralizes unsafe link schemes, and adds a restrictive CSP (`default-src 'none'; style-src 'unsafe-inline'; img-src data:`). Launching **Reveal in file explorer** or **Open in terminal** from the tab context menu scrubs `STRIPPED_CHILD_ENV_VARS` from the child process environment.

## Tool approvals and workspace access

The [composer approval menu](HARNESS.md#permission-order) overrides auto-approval for one chat for this session. **Turbo(YOLO)** can run destructive commands without a prompt. **Request Review** does not create a sandbox. On restart, chats follow Settings again.

[Sidebar projects](FRONTEND.md#lists-search-and-rendering) trust the selected directory for chats assigned to that project, not for the whole app. Moving a chat changes which workspace it can use on its next turn. Removing a project returns its chats to the usual trusted folders from Settings. Project paths are stored in your local profile. Imports discard project assignments so a matching name cannot grant project access.

Approvals are a confirmation boundary, **not** an operating-system sandbox. Once a call runs — approved, auto-approved or allowed by a rule — it has your account’s filesystem and network access; trusted folders constrain path arguments and the shell’s starting directory, not what a shell command may touch. A read can expose secrets to the model and provider.

When agent tools are enabled, **YOLO auto-approval** is the default for the workspace: inside configured trusted folders, unmatched tool calls — including complex, guarded or destructive `bash` commands — run without a prompt. Turn **YOLO auto-approval** off in **Settings → Agent Harness** to review unmatched calls. YOLO does not override matching `Deny` or `Ask` rules, trusted-folder path checks, or restore consent. The [shell](../src/harness/shell.rs) removes provider, search and `UTTER_ENV_FILE` variables (`API_KEY`, `ABL_API_KEY`, `SUBQ_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`, `TAVILY_API_KEY`, `BRAVE_API_KEY`, `EXA_API_KEY`, `PERPLEXITY_API_KEY`, `KAGI_API_KEY`, `JINA_API_KEY`, `FIRECRAWL_API_KEY`, `OLLAMA_API_KEY`, `UTTER_ENV_FILE`) from child environments, not other secrets or access to files. See [permission order](HARNESS.md#permission-order) for the full precedence.

## Sharing and importing chats

**Neither export is sanitized.** Settings and key stores are excluded, but secrets in content remain. Markdown can include attachment names, summaries, thinking, tool arguments and output. JSON includes full [conversation records](../src/models.rs), including attachment text or image data, diffs and local target and backup paths. Review a copy before sharing.

[JSON exports, pre-import backups and imports](../src/storage.rs) share a 512 MiB file limit. Larger exports fail without replacing an existing file. Older JSON bundles and conversation arrays remain readable. Before changing chats, Utter saves the current conversations to `backups/import-*.json`. If the backup fails or chats change while it runs, nothing is imported. Wait for replies to finish before trying again.

Matching IDs keep the local conversation when it is newer or equal; conflicts require confirmation, and replacement is a separate explicit action rather than a silent overwrite. Successful import stops active generations. It drops system messages, regenerates message and attachment IDs, remaps tool-call pairings and clears tool restore paths and running/restored flags. Text, diffs and attachments remain untrusted context for future turns.

## Profile files

[Storage](../src/storage.rs) uses `UTTER_STATE_DIR` if set, otherwise `Utter-Harness` under the OS local data directory (`%LOCALAPPDATA%` on Windows). Keep the directory private and outside trusted workspaces: under YOLO defaults, an added trusted folder grants the model read and write access to everything inside it.

| File | Contents |
|---|---|
| `state.json`, `window.json` | Settings, permissions, tabs and window bounds |
| `chat-start-suggestions.json` | Editable [Chat Starters](FRONTEND.md#lists-search-and-rendering), including approved custom prompts |
| `conversations/*.json` | Plaintext chats, attachments and tool history |
| `secrets.json`, `secrets.pending.json` | Saved API keys, origin bindings, and Sign in with ChatGPT OAuth tokens; pending migration data |
| `mcp.json` | Optional stdio MCP server configuration (`mcpServers`); server `env` values are redacted in `Debug` and excluded from chat exports and session context |
| `.env` | Optional plaintext configuration |
| `backups/` | Pre-import JSON snapshots and raw file contents from tool edits and overwrites |
| `updates/` | Ephemeral staging folder used while verifying a downloaded release archive |
| `model-catalog-v1.cache`, `model-catalog-v1.checked` | Reviewed model metadata and last check marker; remove while closed to reset to bundled data |
| `quota-cache.json` | Cached provider quota/balance/header snapshots keyed by opaque SHA-256 scopes (no keys or emails) |
| `profile.lock` | Exclusive OS lock held through `save_state_now`, `storage::shutdown_writer()` and bounds-writer join |

Windows protects saved keys with user-scoped DPAPI. Unix writes plaintext credentials with mode `0600`. Keep keys out of new state files and debug output. Legacy state and recovery copies may contain plaintext keys.

## Recover safely

1. Close all instances. For a lock error, check directory access and ownership; don’t delete the lock file. Copy the whole profile privately before repairs.
2. Check for sibling `.corrupt-*.bak` or `.read-error-*.bak` files. Recovery copies are best effort. Fix access first; restore known-good files with the app closed. Try repairs on a copy using `UTTER_STATE_DIR`.
3. If credentials are unreadable, preserve both secret files. Restore access under the original account and restart to re-enable credential saves.

For [tool restores](../src/harness/fs_write.rs), save current work separately before reverting. Backups rotate, and a safety copy can fail or be skipped for large files. Review any warning before proceeding.
