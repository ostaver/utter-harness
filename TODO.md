# TODO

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
