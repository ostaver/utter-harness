# Tool harness

[UI driver](../src/ui/harness.rs) → [permissions](../src/harness/permission.rs) → [registry](../src/harness/registry.rs) · [runtime context](../src/harness/runtime_context.rs) · [stdio MCP host](../src/harness/mcp.rs). See [Security](SECURITY.md) for privacy and recovery.

## Verified session context

On every turn, [runtime_context.rs](../src/harness/runtime_context.rs) injects a compact `<session_context>` manifest built strictly from live runtime state: verified OS, version (or `unknown`), architecture, exposed shell (only when `bash` is enabled), active trusted workspace roots, exact exposed wire tools, observation limits (explicitly stating when no screen capture or GUI automation tool is exposed, and that shell exit code `0` does not verify visible GUI results), OS-specific local desktop app discovery and detached launch guidance when `bash` is enabled (plus a rule against guessing website URLs for named apps), permission mode, and live MCP server states. Statements are scoped to the current session rather than assumed from earlier turns.

Utter assumes nothing about optional external CLIs or companion apps on unrelated turns. When Agent Harness is enabled, [on_demand.rs](../src/harness/on_demand.rs) loads bounded workspace instruction files (`AGENTS.md`, fallback `CLAUDE.md`, and `RULES.md`) from active trusted roots into `<project_context>`, and [skills_discovery.rs](../src/harness/skills_discovery.rs) discovers flat `<skill-name>/SKILL.md` packs across trusted workspace roots (`.utter/skills`, `.agents/skills`, `.claude/skills`, `.omp/skills`, `docs/skills`, `docs/SKILLS`), `<data_dir>/skills/`, and standard cross-harness user directories (`~/.agents/skills`, `~/.claude/skills`, `~/.codex/skills`, `~/.cursor/skills`, `~/.gemini/config/skills`, `~/.gemini/skills`, `~/.omp/skills`, `~/.windsurf/skills`). Only session-stable `<project_context>`, pinned initial `<session_context>`, and lightweight `<available_skills>` metadata (`name` + 1-line `description`) enter the system prompt so provider prompt-cache prefixes stay byte-identical across turns; full `SKILL.md` bodies (loaded via the read-only `read_skill` tool, automatically when mentioned, or explicitly via `/skill:<name>`), mid-session permission/MCP/date deltas (`<session_context_update>`), and bounded off-thread **Aside** probes attach to the triggering user message (cached in memory across tool rounds and subsequent turns, deduplicated per active conversation slice, and cleared on message edits).

## One assistant turn

When tools are available, Utter asks the model for brief progress updates on multi-step tasks. These appear alongside the actual operations in the [work timeline](FRONTEND.md#frames-and-tasks). Updates depend on the provider; the app does not invent commentary when the model sends only tool calls.

Only requests that offered tools can start a tool round. Turning the local harness on during a tools-off reply cannot authorize local calls from that reply. Web search and page fetching (`web_search` and `web_fetch`) are always enabled without a UI toggle or trusted folder; turning off **Agent Harness** still stops local file and shell calls.

`run_tool_round` serializes tool rounds under the shared tool lock. Contiguous auto-approved read-only and web calls (`web_search`, `web_fetch`, `read_file`, `list_dir`, `glob`, `grep`, `read_skill`) run concurrently up to 4 in flight while preserving message order; mutating calls (`edit`, `write_file`, `bash`) and any `Ask` approval prompt run serially. Each `Role::Tool` card pairs by `tool_call_id`. Send `content` verbatim to the model; keep summary, diff and backup metadata on `ToolInfo`.

1. Verify the tool exists in the shared registry, require a JSON object, canonicalize arguments and decide (rejecting unknown tools before opening the Approval Modal). For `Ask`, build the preview and unified diff (including `write_file` overwrites) off-thread via `spawn_blocking`, showing the full command and timeout or write/edit payload and replacement scope, capped at 400 diff lines with Show all / Show less, Jump to chat and Copy controls. No answer in 45 s means deny.
2. Before granting or dispatching, require the same live, uncancelled run, enabled harness, identical re-canonicalized arguments and unchanged decision. Execute via Tokio `spawn_blocking`; discard stale results.
3. Stop synthesizes cancelled replies for missing IDs. [Pairing repair](../src/compaction.rs) removes duplicates. Keep the provider `Route` across rounds. Count tool batches since the last user message, not calls. At the configured limit (default 25, range 1–50), request one final tools-disabled synthesis.

## Goals

`/goal <objective>` starts a goal in this chat. A tools-off planning request prepares acceptance criteria. After each answer, a separate tools-off reviewer checks the objective and criteria against recent transcript excerpts, including tool output and diffs. A pass requires an answer and an exact supporting quote per check; if tools ran, at least one quote must come from successful, unrestored tool output. The reviewer can miss mistakes. It cannot inspect the current filesystem, rerun tests or independently browse sources. Check the evidence before relying on a result.

When the reviewer finds a fixable gap, Utter gives the worker its feedback and continues automatically. The goal replaces the normal round cap with cumulative budgets and progress checks. Repeated tool results, repeated unsuccessful reviews without progress, denied approvals, missing input, provider failures and invalid reviews pause work. Normal tool permissions still apply. Switching tabs doesn't stop work; reopening the app restores unfinished goals paused.

- `/goal` or `/goal show` displays the objective. The composer tracks criteria, evidence, status, active time, tokens, estimated spend and tool rounds.
- `/goal pause` or the ordinary Stop button interrupts work. `/goal resume` uses the currently selected route, keeps usage and resets stall detection. Supply any missing information in chat before resuming. `/goal verify` reviews again without automatically starting work.
- `/goal edit` loads the objective into an empty draft. `/goal edit <objective>` or `/goal set <objective>` starts over with fresh counters, keeping the limits and verifier. Use `set` for objectives starting with a reserved command. Editing earlier chat history clears the goal. `/goal off` stops and removes the goal, not the conversation.
- While idle, `/goal budget 200k`, `/goal budget time 45m` and `/goal budget cost 2.50` set total token, active time and estimated USD limits. Defaults: 200,000 tokens, one hour, no dollar limit. Time accepts `s`, `m`, `h`; tokens accept `k`, `m`. Use `tokens off`, `time off` or `cost off` after `/goal budget` for individual limits. `/goal budget off` removes all three. Token and cost limits are checked after requests, not billing caps: a request can overshoot, pricing is approximate and missing usage is estimated. Interrupted requests may not report charges.
- With a dollar limit, unpriced usage pauses the goal rather than counting as free. Check [estimated spend](BACKEND.md#provider-contract) and disable the dollar limit to continue with token and time budgets.
- `/goal verifier <model-id>` selects another review model on the same provider endpoint; `/goal verifier off` restores the worker model. Planning, work and review can all incur charges.

## New chat suggestions

With Agent Harness enabled, ask for changes such as “Add a custom new-chat suggestion for reviewing a release checklist.” `manage_suggestions` can list IDs and titles, get one entry, add or replace an entry by ID, or remove it. Each `pack` selects a section of [chat-start-suggestions.json](FRONTEND.md#lists-search-and-rendering). Changes apply on **More ideas** or the next new chat.

This tool accepts pack names, not filesystem paths. A matching Deny rule blocks access. Otherwise each call requires one-time approval even with YOLO on. Review the proposed text before approving. Tool arguments and returned data become part of the conversation and can be sent to the provider. Don't put secrets in suggestions.

With **Chat Starters** and **Personalized starters** on, the agent can also propose a reusable custom idea after repeated requests of the same kind in the current chat. It uses the normal tool round and approval flow, not a background generation. The local category history isn't sent to the model. Approved custom entries remain until removed, even if personalization is turned off.

## Permission order

A chat in a sidebar project uses only that project's selected directory for workspace instructions, workspace skills, file tools, shell working directories and restores. Relative paths start there. Selecting a project does not add its directory to **Trusted Folders**. If the directory is offline or redirects elsewhere, the chat has no active workspace; it never falls back to the global folders. Chats outside projects continue to use **Trusted Folders**. Permission rules, session grants and YOLO settings still apply across chats. A grant does not make a directory trusted.

When agent tools are enabled, **YOLO auto-approval** is on by default. It allows tool calls without a matching rule, including complex, guarded or destructive shell commands. Turn it off in **Settings → Agent Harness** to review unmatched calls. Turning it on does not override explicit `Deny`/`Ask` rules, trust boundaries or restore consent.

The shield in the composer changes approvals for **this conversation until you quit Utter**. **Auto** follows the current setting. **Request Review** turns auto-approval off for this chat; **Turbo** turns it on. Choose before sending; the control is locked while the chat runs. These choices do not enable disabled tools or change trusted folders. Explicit rules and session grants still apply. A new chat or fork starts on Auto.

Persist `raw_roots()` even when offline (Settings → Agent Harness marks unresolvable roots `(offline)`, shows Allow/Deny/Ask rule badges and lets you remove individual session rules); authorize only against canonical `roots()`. Relative paths and omitted optional paths or `cwd` use the first root. Resolve existing parents for new paths; fail closed on dangling links. On Windows, `is_reparse_or_symlink` rejects name-surrogate reparse points (`IsReparseTagNameSurrogate`), allowing OneDrive/CompactOS/ProjFS workspaces while blocking symlinks and junctions. Reject NUL everywhere; Windows also rejects drive-relative paths, alternate streams, trailing dots/spaces and DOS devices.

1. Invalid or escaped targets and any matching `Deny` win.
2. When YOLO is off, guarded shell syntax or destructive commands force `Ask` even over `Allow`. Test wrappers, quoted programs, nested shells and path-qualified executables. Normalize the program token without losing flags; don't treat quoted data as commands. This is a heuristic, **not a sandbox**: only `cwd` is confined, not command effects.
3. Otherwise maximize `2 × non-* characters + exact-tool bonus (1)`. `Ask` wins ties. Match canonical paths or trimmed commands. Windows folds case for paths and shell denies.
4. With no matching rule, YOLO allows the call; otherwise it asks.

Once creates no rule. Session is in memory; Always persists. Never grant a primary value containing `*` or a guarded command (`PermissionEngine::can_grant`); the Approval Modal hides Session/Always buttons when ungrantable. `bash` grants are session-only, bound to exact trimmed command and canonical directory.

## Execution limits

[Readers](../src/harness/fs_read.rs) and [shell](../src/harness/shell.rs) truncate output at 24,000 characters.

| Tool | Behavior and bounds |
| --- | --- |
| `read_file` | Numbered lines, 1-based offset, limit 1–5,000. Seek 64 MiB, line buffer 1 MiB, slice budget 512 KiB. |
| `read_skill` | Lists discovered local `SKILL.md` packs (when `name` is omitted) or loads one named skill body (capped at 64 KiB / 16,000 chars) on demand. |
| `list_dir` | Scan 5,000 entries, return 500; mark links without following. |
| `glob` | Recursive path pattern pruned to literal directory prefixes, 500 matches. Both recursive walkers skip links/name-surrogate reparse points and stop beyond depth 12. |
| `grep` | Streamed regex, optional case folding, 500 hits; single-open binary skip, skips common build/dependency dirs, searches first 256 KiB of up to 2,000 files and centers long-line excerpts at 400 chars. |
| `edit` | Unique literal replacement unless `replace_all`. Both writers verify identity and `ctx.roots` before reading and require existing text to be strict UTF-8 without NUL; input file and result each ≤2 MiB. |
| `write_file` | Create or replace whole file (attaching unified diffs for both); identical content skips writing. |
| `bash` | `timeout_s` 1–300; drain both pipes concurrently, retain 2 MiB each (preserving partial buffered output on timeout), wait ≤5 s per pipe. |
| `web_search` | 15-provider chain (`tavily`, `exa`, `brave`, `perplexity`, `kagi`, `firecrawl`, `jina`, `searxng`, `ollama`, cross-provider `openai`/`anthropic`/`gemini` grounded side-calls, plus keyless DuckDuckGo HTML/Lite, Bing RSS and Wikipedia), 1–15 results, `domains`, `exclude_domains`, `recency`, `provider` override, custom `WEB_SEARCH_ORDER`/`WEB_SEARCH_EXCLUDE`, 12 s per-provider timeout, circuit-breaker cooldowns and 5 min TTL cache. ChatGPT mode uses OpenAI's hosted `web_search` first and falls back automatically if rejected. |
| `web_fetch` | Public `http`/`https` (auto-upgrading bare `www.`, rejecting credentials and SSRF targets with DNS pinning across up to 5 redirects), 3 MiB download / 4 MiB decompressed cap (`gzip`/`deflate`), native structured handlers for GitHub, Reddit, Wikipedia, arXiv, Crates.io, npm, PyPI, Hacker News, Stack Exchange and YouTube, `llms.txt` and same-origin Markdown alternate discovery, HTML-to-Markdown + JSON-LD + RSS/Atom + anti-bot/SPA classification + optional Jina/Firecrawl SPA fallback, `query` focusing, `offset` paging, `extract_links` and 5 min cache. |

Cancellation and deadlines are cooperative across every built-in tool. Context deadline uses the larger of configured and requested timeouts; shell also enforces its own requested or default timeout. Readers and walkers return a timed-out error instead of partial results. Writers check before backup and every rename attempt; an already-started atomic rename is allowed to finish rather than risking a partial target. Strip provider keys, search/LLM API keys (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`, `TAVILY_API_KEY`, `BRAVE_API_KEY`, `EXA_API_KEY`, `PERPLEXITY_API_KEY`, `KAGI_API_KEY`, `JINA_API_KEY`, `FIRECRAWL_API_KEY`, `OLLAMA_API_KEY`) and `UTTER_ENV_FILE`. Prefer system PowerShell on Windows (preserving native `$LASTEXITCODE`, with Job Object and `taskkill` fallback on both abnormal and normal exit) or `/bin/sh -c` on Unix (own process group; on macOS, append existing standard user tool directories like Homebrew and Cargo to `PATH` when absent from a `.app` bundle environment without overriding system directories). Kill the tree on timeout, cancellation, **and normal shell exit** so background descendants cannot survive a completed tool call or hold its pipes open. Unix cleanup is best-effort after the child is reaped; the small PGID-reuse window is an OS limitation, not a sandbox guarantee.

Readers, recursive walkers, grep files, and shell `cwd` re-resolve the target and its ancestors on the blocking worker immediately before I/O/spawn. The roots captured at approval remain authoritative; a root or parent swapped to a link outside them fails closed. These checks narrow TOCTOU races but do not turn a trusted folder into a sandbox.

## Writes and restore

**Changes** groups successful built-in `edit` and `write_file` operations by prompt and folder. Each row shows the diff recorded at write time, not a comparison with the current working tree. Shell and MCP operations aren’t attributed to the agent here. **Deleted on disk** means a recorded target is missing. Older chats may lack receipts for additions. Imported transcripts can’t authorize local actions.

**Check files** compares the latest write to the file on disk. **Accept** saves a review mark, not a filesystem action. To undo repeated writes individually, start with the latest. If a modified file changed or disappeared, use **Review restore** to compare it with its backup. A changed addition can’t be removed automatically.

**Restore turn** includes accepted writes, skips restored writes and checks each file, its backup chain and the active workspace before making changes. A later write from another turn must be undone first. Restoring removes verified additions and returns modified files to their first saved version. Missing backups or intervening edits block the operation. Each file is checked again before replacement or removal. This isn’t a filesystem transaction: a late failure can leave some files restored. Check the **Restored** labels before retrying.

**Open in editor** uses an absolute executable path from `VISUAL` or `EDITOR` (no arguments), otherwise Notepad on Windows, the default text editor on macOS, or a file picker. The adjacent arrow selects a trusted editor executable for this app session.

[Writers](../src/harness/fs_write.rs) verify canonical identity and captured `ctx.roots` before initial reads, and recheck canonical identity and the exact approved content hash before backup and atomic rename; new-file writes also reject a target that appears meanwhile. Parent chains are verified before temp-file creation. Edits and overwrites attempt raw backups under `data_dir()/backups` (five per target, 128 files/64 MiB globally). Record the target, pre-write SHA-256 or explicit creation flag, and post-write SHA-256 even if no backup is available. The final check-to-rename or check-to-remove interval remains a small OS-level race, so approval still requires reviewing the target and diff.

Restoring an earlier version requires a target-bound backup, trusted target and no `read_file` or `write_file` denial. Review changed, missing or unverified targets and failed or oversized (>8 MiB) safety copies. Protect the selected backup from rotation. Bind consent to both paths and hashes; revalidate before every rename attempt.

## MCP servers (stdio)

[mcp.rs](../src/harness/mcp.rs) loads standard `"mcpServers"` configuration from `<data_dir>/mcp.json` (exposed in **Settings → Agent Harness → MCP servers** with **Open mcp.json** and **Reload** controls). Each server entry accepts `command`, optional `args`, optional `env` (redacted in `Debug`), optional `cwd`, optional `enabled` (default `true`), and optional `instructions` (default `true`, controlling whether the server's `initialize.instructions` string is rendered in `<session_context>` once verified, capped at 2,000 chars). Invalid or unreadable `mcp.json` files are never overwritten.

Configured servers only spawn while **Agent Harness** is enabled, using stripped child environments (`STRIPPED_CHILD_ENV_VARS`) and macOS developer `PATH` augmentation. Lifecycle states remain strictly distinct (`configured, not started`, `starting`, `started (tools unverified)`, `tools verified`, `error`). Only tools discovered via `initialize` → `tools/list` are advertised as `mcp__<server>__<tool>` wire tools and dispatched via `tools/call` (serially under `tool_lock`, honoring `Deny`/`Ask`/YOLO permission rules). Active MCP child processes are terminated cleanly on reload, harness toggle-off, and app shutdown.

## Adding a tool

Implement `Tool` and register in `default_registry()`. Validate arguments, bound I/O and poll both cancellation and the context deadline. Update path resolution, rule matching, approval preview and tool summary. Test success, escapes, denial, cancellation and limits beside the implementation. Run `cargo test --locked harness` in the [isolated environment](DEVELOPMENT.md).
