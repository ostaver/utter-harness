# Changelog

All notable changes to Utter Harness are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.1] - 2026-12-30

### Added

- **Codex WebSocket delta continuation & native compaction**: pooled RFC 6455 WebSocket (`wss://.../responses`) continuation chaining `previous_response_id` with delta-only inputs, native compaction support, and context pruning.
- **Anthropic prompt-cache breakpoints & per-turn cache badge**: automatic Anthropic prompt-cache breakpoints and a per-turn cache badge in chat messages.
- **Cheap prediction routing**: routes Predictive Typing requests to a lighter model where applicable to reduce quota burn.
- **Engineering guides & decision records**: added `docs/DECISIONS/` (`0001-run-identity`, `0002-profile-writes`, `0003-local-execution`) along with `docs/PERFORMANCE.md`, `docs/STORAGE.md`, `docs/TESTING.md`, and `docs/THREAT_MODEL.md`.

### Changed

- **Embedded Chat Starters defaults**: compiled `assets/chat-start-suggestions.json` directly into the executable and removed the loose copy from Windows, macOS, and Linux release packages (editable starters remain in the user profile directory).
- **Release naming**: GitHub Releases now use the version tag directly (e.g. `v0.5.1`) as the release title.

### Fixed

- **Codex prompt caching, encrypted reasoning replay & prediction quota burn**: always attach `prompt_cache_key`, send Codex sticky-routing headers (`session_id`, `conversation_id`, `x-codex-turn-state`), replay encrypted reasoning items ephemerally in memory across turns and tool rounds, and keep system prompt prefixes byte-identical by moving dynamic `<session_context_update>` deltas and on-demand skills to the triggering user message.

## [0.5.0] - 2026-12-29

### Added

- **Local model support**: select **Local** during setup or in **Settings → Providers** to discover Ollama and llama.cpp models, chat without an API key over loopback, and track the active context window after loading.
- **In-app updater & build badge**: check for GitHub Releases in **Settings**, verify SHA-256 checksums, atomically replace the app binary (deferring restarts during active turns), and display a `DEVELOPMENT` header badge on non-official source builds.
- **Chat & composer UX**: per-tab composer drafts and staged attachments, conversation branching/forking from any message, Command Palette (`Ctrl+Shift+P`), sidebar pinning/folders/tags and optional `/book` document-body search, click-to-open composer context meter (`///`) popover, per-chat approval mode menu, and local `SKILL.md` querying in the `/` slash menu with direct `<on_demand_context>` injection.
- **Multi-provider registry & pricing catalog**: compiled provider manifests (`assets/providers/`) with native OpenAI Chat, OpenAI Responses, Anthropic Messages, and Gemini GenerateContent protocols, bundled offline model catalog with automated weekly metadata checks, and per-request context/rate pinning separating reported, estimated, and unknown costs.
- **Provider quota probing & rate-limit headers**: account-scoped quota probing and caching, provider rate-limit header parsing (OpenAI, Anthropic, Groq, Cerebras, Mistral, Fireworks, Together, IETF `RateLimit-*`), and separate quota vs. local activity reporting.
- **Process metrics**: Windows private working set RAM reporting in the performance metrics strip.

### Changed

- Updated **Sign in with ChatGPT** to connect through the ChatGPT Codex Responses endpoint (`chatgpt.com/backend-api/codex`) with `wham/usage` quota checks and model discovery.

## [0.4.1] - 2026-12-26

### Added

- **Minimize to tray & Quick Composer**: system tray integration with background idle trimming and a global Quick Composer overlay (`Alt+Space` on Windows, `Option+Space` on macOS).

### Changed

- Standardized typography, spacing, and contrast tokens across views, added theme presets, consolidated Chat Starters into `assets/chat-start-suggestions.json` separate from Predictive Typing, moved bundled system assets under `assets/system`, and refined window controls.
- Scoped GitHub Actions platform checks to `main` pushes, PRs to `main`, and manual dispatches.

## [0.4.0] - 2026-12-25

### Added

- **Verified `<session_context>` & MCP host**: runtime capability manifest (`src/harness/runtime_context.rs`) with live OS/version/arch, shell, trusted workspace roots, exposed tools, OS-aware local desktop app discovery, and live MCP server status; first-class stdio MCP host (`src/harness/mcp.rs`) reading `"mcpServers"` from `<data_dir>/mcp.json`, capturing `initialize.instructions`, with **Settings → Agent Harness → MCP servers** UI, JSON-RPC 2.0, stripped child credentials, redacted `Debug`, and permission-engine integration.
- **Skills & workspace context**: cross-harness `SKILL.md` discovery with `read_skill` progressive disclosure, workspace `AGENTS.md`/`CLAUDE.md`/`RULES.md` project context loading, and on-demand Aside CLI context pulling.
- **Persistent chat goals**: budgeted execution, evidence review, and dashboard controls for long-running goal mode.
- **Desktop UI & theming overhaul**: Cursor theme preset, Default/Strong contrast modes, shared squircle corner radius tokens, centered Settings modal overhaul, redesigned new-chat view with personalized greetings and animated editable starters, inline context meter ring (including baseline system prompt and tool schema tokens), and Utter logo gradient.
- **Tabs, timeline & navigation**: tab context menu, pinned tabs, Chrome-like dynamic tab sizing, conversation timeline bar, sticky prompts, collapsible turns, sidebar scrollbar, and smoother sidebar/UI animations.
- **Open-source governance & CI**: [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), this changelog, structured GitHub issue/PR templates, Dependabot configuration, Linux (`ubuntu-24.04`) CI job in [Platform checks](.github/workflows/check.yml), and standard Cargo metadata.

### Changed

- Removed the `gpt-5` block and curated allowlist exclusions from model discovery.
- Tightened markdown cache memory usage, capped Tokio worker threads, and lazy-loaded inactive chats.
- Updated dependencies (`reqwest` 0.13, `rfd` 0.18, `quick-xml` 0.43, `sha2` 0.11).

### Fixed

- Fixed Linux build error in `reveal_in_file_explorer` (`std::path::PathBuf` qualifier in `src/theme.rs`).
- Fixed Usage modal rolling 5h/7d fallback, January month label, and check latency.
- Fixed variable-length RFC 3339 timestamps in JSON export bundles (`src/storage.rs`) that could make export size-limit tests flaky across sub-second boundaries.
- Updated the `web_fetch` HTTP `User-Agent` to embed `CARGO_PKG_VERSION` and point to `https://github.com/ostaver/utter-harness`.
- Bundled SIL Open Font License 1.1 notices (`OFL-Inter.txt`, `OFL-JetBrainsMono.txt`) and `LICENSE` across Windows, macOS, and Linux release packages, and updated macOS first-launch instructions to match **Sign in with ChatGPT** and **Settings → Providers**.

## [0.3.0] - 2026-12-23

### Added

- **Usage dashboard (`/usage`)** with live ChatGPT quota-window queries (`wham/usage`), rate-limit header capture, and a 53-week local activity heatmap.
- **Slash commands** for session model switching (`/switch`), reasoning effort (`/effort`), goal mode (`/goal`), and usage inspection (`/usage`), plus automatic reasoning-effort tier fallback.
- **Sign in with ChatGPT** (OAuth 2.0 + PKCE dynamic client registration) using OpenAI's Responses API alongside API-key providers.
- **Always-on web search and `web_fetch`** with a 15-provider search chain, SSRF protections, and structured handlers for GitHub, Reddit, Wikipedia, arXiv, Crates.io, npm, PyPI, Hacker News, Stack Exchange, and YouTube.
- **Automated cross-platform GitHub Release workflow** producing Windows `.zip`, macOS Universal `.dmg`/`.zip`, and Linux `.tar.gz` bundles with SHA-256 checksums.

### Fixed

- Cross-platform path-escape, reserved-filename, and Unix symlink-swap test compatibility.

## [0.2.1] - 2026-12-22

### Added

- Windows, macOS (selectable runner and architecture), and Linux packaging workflows and desktop scripts.

[Unreleased]: https://github.com/ostaver/utter-harness/compare/v0.5.1...HEAD
[0.5.1]: https://github.com/ostaver/utter-harness/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/ostaver/utter-harness/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/ostaver/utter-harness/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/ostaver/utter-harness/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ostaver/utter-harness/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/ostaver/utter-harness/releases/tag/v0.2.1
