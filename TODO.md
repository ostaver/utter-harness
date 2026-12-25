# TODO

## Memory & Performance
- [ ] Profile macOS RAM breakdown with `footprint $(pgrep utter-harness)` to confirm the `IOAccelerator`/`IOSurface` (Metal drawables + atlases) vs. `MALLOC` (Rust heap) split (observed baseline: ~32 MB Windows Private Working Set vs. ~106 MB macOS `phys_footprint` on 1 tab, ~113 MB on 6 tabs).
- [ ] Trim and tighten `MARKDOWN_CACHE` (`src/ui/markdown.rs`):
  - Lower the 32 MiB cache budget (e.g., to ~8 MiB).
  - Evict cached entries when chats are deleted (and optionally trim non-active tabs beyond a small recent window).
  - Avoid storing a full duplicate `String` copy (`entry.text`) for non-streaming messages.
- [ ] Cap Tokio worker threads in `UtterApp::new` (`src/ui/app.rs`) instead of spawning one worker per logical core (e.g., `.worker_threads(2)` or `<= 4`).
- [ ] Lazy-load inactive conversation bodies and attachments (`src/storage.rs`): keep lightweight metadata in memory for closed chats and load full messages/attachments on demand when opened.

## Tabs & UI
- [ ] Tab context menu (right-click a tab in `src/ui/tabs.rs`):
  - Close
  - Close this tab
  - Close other tabs
  - Close all tabs
  - Close right
  - Close left
  - Pin tab
  - Open Markdown preview
  - Reveal in file explorer
  - Open in terminal
- [ ] Add new themes (`src/theme.rs`, Settings theme selector, and `IDENTITY.md`).

## Extensibility
- [ ] Add plugins support (namespaced bundles for skills, tools/MCP servers, rules, and themes).

## Documentation
- [ ] Compact and optimize agentic documentation (`AGENTS.md`, `docs/ARCHITECTURE.md`, `docs/BACKEND.md`, `docs/FRONTEND.md`, `docs/HARNESS.md`, `docs/SECURITY.md`, `docs/DEVELOPMENT.md`).
