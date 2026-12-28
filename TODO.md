# TODO

## Official App Certificates
- [ ] **Coming soon** — paid signing required to remove first-launch OS warnings (macOS Gatekeeper / Windows SmartScreen).
- [ ] **macOS:** Enroll in Apple Developer Program ($99/year), create a Developer ID Application cert, and add `notarytool` + `stapler` steps to `scripts/package-macos.sh` and `.github/workflows/release.yml` (signing hook via `APPLE_SIGN_IDENTITY` already exists).
- [ ] **Windows:** Apply for free OSS signing via [SignPath Foundation](https://signpath.org/) or purchase Azure Artifact Signing / a CA cert, then sign `utter-harness.exe` before zipping in `scripts/package-windows.ps1` and `.github/workflows/release.yml`.

## Memory & Performance
- [ ] Profile macOS RAM breakdown with `footprint $(pgrep utter-harness)` to confirm the `IOAccelerator`/`IOSurface` (Metal)


## Layout & Drag & Drop
- [ ] **Zed-style split panes & docking** — drag tabs, chats, or panels to any pane edge (left, right, top, bottom) to split, onto another tab bar to move, or to center to merge, with live drop-zone previews and resizable split dividers.
- [ ] **Draggable tabs** — reorder tabs within a tab bar, move tabs across split panes, support detaching/docking, and persist pane/tab layout across sessions.
- [ ] **Draggable chats & sidebar items** — reorder chats, drag chats between groups/sections, and drag a chat straight into a tab bar or split pane to open it there.
- [ ] **Workspace-wide drag & drop** — consistent click-and-drag interactions across panels, docks, and lists (e.g., sidebar sections and future terminal/file panels) with smooth insertion indicators and transitions.
- [ ] **Drag and drop files into the chat composer** — dedicated composer drop target with drag-over highlight and drop feedback (extending the existing root `ExternalPaths` `on_drop` handler in `src/ui/app.rs`), supporting OS files/folders and internal items, clear unsupported-file feedback, and reordering attachments.

## UI
- [ ] Add new themes (`src/theme.rs`, Settings theme selector, and `IDENTITY.md`).

## Extensibility
- [ ] Add plugins support (namespaced bundles for skills, tools/MCP servers, rules, and themes).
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

## Localization (l10n)
- [ ] Set up Crowdin translations for community localization.
- [ ] Extract `src/app_text.rs` strings into a translatable source format (e.g., Fluent/JSON) and wire up Crowdin sync + language switcher in Settings.
