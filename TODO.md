# TODO

## Official App Certificates
- [ ] **Coming soon** — paid signing required to remove first-launch OS warnings (macOS Gatekeeper / Windows SmartScreen).
- [ ] **macOS:** Enroll in Apple Developer Program ($99/year), create a Developer ID Application cert, and add `notarytool` + `stapler` steps to `scripts/package-macos.sh` and `.github/workflows/release.yml` (signing hook via `APPLE_SIGN_IDENTITY` already exists).
- [ ] **Windows:** Apply for free OSS signing via [SignPath Foundation](https://signpath.org/) or purchase Azure Artifact Signing / a CA cert, then sign `utter-harness.exe` before zipping in `scripts/package-windows.ps1` and `.github/workflows/release.yml`.

## Memory & Performance
- [ ] Profile macOS RAM breakdown with `footprint $(pgrep utter-harness)` to confirm the `IOAccelerator`/`IOSurface` (Metal)

## UI
- [ ] Add new themes (`src/theme.rs`, Settings theme selector, and `IDENTITY.md`).

## Extensibility
- [ ] Add plugins support (namespaced bundles for skills, tools/MCP servers, rules, and themes).
- [ ] Add click + drag support (Files, Tabs, Chats, etc...)
- [ ] Add terminal (headless, optimal)

## Documentation
- [ ] Compact and optimize agentic documentation (`AGENTS.md`, `docs/ARCHITECTURE.md`, `docs/BACKEND.md`, `docs/FRONTEND.md`, `docs/HARNESS.md`, `docs/SECURITY.md`, `docs/DEVELOPMENT.md`).

## Composer overhaul
- [ ] Integrated model and reasoning selectors.
- [ ] Visible working directory and Git branch when available.
- [ ] Compact permission mode selector.
- [ ] Animated attachment previews.
- [ ] Clearer context usage indicator. (Model Schema Build, for each provider)
- [ ] Smoother expansion when writing multiline prompts.

## Minimize to Tray

- [ ] Implement minimize to tray by default.
- [ ] Ensure it's optimal, animations stopped, efficiency maxed.

## Localization (l10n)
- [ ] Set up Crowdin translations for community localization.
- [ ] Extract `src/app_text.rs` strings into a translatable source format (e.g., Fluent/JSON) and wire up Crowdin sync + language switcher in Settings.
