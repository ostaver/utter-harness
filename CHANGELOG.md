# Changelog

All notable changes to Utter Harness are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Verified `<session_context>` runtime capability manifest (`src/harness/runtime_context.rs`) injected per turn with live OS/version/arch, shell, trusted workspace roots, exact exposed tools, observation limits (separating shell execution from visual/GUI confirmation), and live MCP server status.
- First-class stdio MCP host (`src/harness/mcp.rs`) reading standard `"mcpServers"` configuration from `<data_dir>/mcp.json`, with **Settings → Agent Harness → MCP servers** UI (open config, reload, distinct lifecycle badges), JSON-RPC 2.0 `initialize`/`tools/list`/`tools/call`, stripped child credentials, redacted `Debug`, and permission-engine integration.
- Open-source community and governance documentation: [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and this changelog.
- Structured GitHub issue templates (`bug_report.yml`, `feature_request.yml`, `config.yml`), pull request template, and Dependabot configuration for Cargo and GitHub Actions.
- Linux (`ubuntu-24.04`) build and isolated test job in [Platform checks](.github/workflows/check.yml).
- Standard open-source package metadata (`repository`, `readme`, `keywords`, `categories`) in [Cargo.toml](Cargo.toml).

### Fixed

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

[Unreleased]: https://github.com/ostaver/utter-harness/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/ostaver/utter-harness/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/ostaver/utter-harness/releases/tag/v0.2.1
