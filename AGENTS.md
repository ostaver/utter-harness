# Working on Utter Harness

Utter is a native Rust desktop binary. GPUI owns the window and interaction state; Tokio runs provider requests and tool jobs. There is no separate app server. Start with the relevant rows, not the entire documentation set.

## Read before editing

| Task | Required guide |
|---|---|
| Cross-module work or unfamiliar control flow | [Architecture](docs/ARCHITECTURE.md) |
| `src/ui/`, `main.rs`, `theme.rs` or `assets.rs` | [Frontend](docs/FRONTEND.md) (and [official GPUI docs](https://gpui.rs/docs/) / [docs.rs](https://docs.rs/gpui/)) |
| Any layout, type, color, icon or motion change | [Identity](IDENTITY.md) **and** Frontend |
| Providers, SSE, context or documents | [Backend](docs/BACKEND.md) |
| Persistence, migrations or shutdown saves | [Backend saves](docs/BACKEND.md#saving-a-change) and [Storage checklist](docs/STORAGE.md#change-checklist) |
| Tools, approvals, commands on disk or restores | [Harness](docs/HARNESS.md) |
| Credentials, data leaving the app, imports or file access | [Security](docs/SECURITY.md) and [Threat model review](docs/THREAT_MODEL.md#review-a-change) |
| Build, test or extend the app | [Development](docs/DEVELOPMENT.md) and [Regression matrix](docs/TESTING.md#choose-a-check) |
| CPU, memory or latency | [Performance](docs/PERFORMANCE.md#capture-a-baseline) — measure the unchanged revision before editing |
| Changing a cross-layer constraint | [Decision records](docs/DECISIONS/README.md) — read the relevant trade-off and verification steps |

Use [README](README.md) for user workflows. Plans are not descriptions of shipped behavior.

## Invariants across layers

- Keep GPUI responsive: isolate continuous ambient animation in child entities, scale fixed SVGs via transforms and offload heavy prep or diffs to blocking workers. Route background work by chat ID and generation token, not the selected tab. Preserve the resolved provider through every tool round. Never execute incomplete calls; Stop must pair outstanding calls with cancelled results.
- Use `storage::data_dir()`, shared `Arc<Conversation>` snapshots and the ordered writer. Keep the profile lock through the synchronous shutdown flush and `storage::shutdown_writer()` join. Never overwrite unreadable credentials or prune unmanaged files.
- Keep provider keys out of state, logs and shell environments; never add key stores to exports. Preserve origin binding, structured `ModelMessage.images` (never in-band tags) and redacted `Debug`. Do not assume conversation content is safe to share.
- Resolve paths and shell working directories through `PermissionEngine`. Preserve deny precedence, destructive-command prompts, execution-time path checks and restore consent. A trusted folder is not a shell sandbox.
- Keep interface copy keyed for DevTerms in [app_text.rs](src/app_text.rs). Follow [Frontend](docs/FRONTEND.md#interface-copy) for what belongs in the catalog. Reuse existing theme, hover, input, modal-gating and focus patterns.

## Verify

Use Windows PowerShell 5.1; don't chain with `&&` or `||`. Follow [isolated checks](docs/DEVELOPMENT.md#isolated-checks) **before** launching tests or a development profile. Run focused filters and confirm they matched tests. Verify the actual desktop for UI work. Integration requires formatting, warning-free Clippy and locked tests. Never use personal credentials or a live provider by default.

For tab, streaming or retry changes, check [run identity](docs/DECISIONS/0001-run-identity.md) with the [late-event scenario](docs/TESTING.md#multi-step-checks): switch chats, stop and retry, then deliver the old final event. It must neither redirect output nor finish the replacement turn.

For documentation-only changes, check local links and heading anchors and run `git diff --check`. Verify behavior claims against the implementation.

Update the owning guide when behavior changes; link to it instead of copying rules or pinning incidental counts. Report checks run and any unverified platform or manual step.
