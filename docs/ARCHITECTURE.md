# How Utter Harness works

Utter is one Rust desktop application. **Frontend** means the GPUI window and interaction code. **Backend** means the Rust services and the Harness itself, it calls in-process, not an HTTP server. The configured model provider handles inference. [Other network flows](SECURITY.md#what-leaves-the-device) include web tools and update checks. Shell tools launch child processes.

```mermaid
flowchart LR
    subgraph App[Utter Harness]
        Views[GPUI views] <--> Controller[UtterApp]
        Controller --> Context[History and document selection]
        Context --> Client[Provider client]
        Client -->|Stream events| Controller
        Controller -->|Tool calls| Gate[Permission engine]
        Gate -->|Approved| Tools[Local tools]
        Tools -->|Results| Controller
        Controller -->|Snapshots| Writer[Ordered writer]
    end
    Client <-->|HTTP| Provider[Model provider]
    Writer --> Profile[Local profile]
    Tools --> OS[Filesystem and shell]
```

[Decision records](DECISIONS/README.md) explain the trade-offs behind run identity, ordered saves and local execution.

## Follow one message

1. [The composer](../src/ui/app.rs) handles slash commands locally or adds a user message to the selected chat. The first send creates the chat behind a pending tab. Each tab owns its unsent composer draft, staged attachments and pending skill; each chat owns its history and can be branched from any message.
2. [Completion](../src/ui/completion.rs) appends a placeholder, pins the conversation snapshot and resolves the provider route. It builds context from history, any summary and eligible attachments, then releases the snapshot before streaming. [Backend details](BACKEND.md).
3. The client pushes events through a bounded channel. GPUI drains batches, checks the chat ID **and** [generation token](../src/ui/generation.rs), then updates that answer. Changing tabs doesn't redirect deltas. A late event cannot finish a replacement turn.
4. Only a successfully completed response can start a [tool round](HARNESS.md). The app checks permissions, records results in the originating chat and continues on the same route. Chats can stream concurrently; tool rounds share one lock and approval surface.
5. Completion or Stop settles the turn and queues a save. Stop removes an empty placeholder but keeps a partial answer with a separate interruption notice. Retry replaces the old answer only on success.

## Who owns what?

| Execution context | Responsibilities | Boundary |
|---|---|---|
| [GPUI foreground](FRONTEND.md) | `UtterApp`, inputs, tabs, overlays, generation identity and painting (with isolated child entities such as `DnaHelixView` for continuous ambient animation) | `cx.spawn` is still foreground. Mutate entities inside `update`; notify after visible changes. |
| Tokio runtime (capped at 2 workers) | HTTP, timers, stream parsing and tool coordination | Send data, not GPUI entities. Check cancellation before applying results. |
| Blocking workers and GPUI background executor | Tool I/O, approval previews/diffs, compaction prep, document extraction, book indexing, file dialogs and sidebar search | Snapshot inputs first. Results may arrive after a window closes or a draft changes. |
| [State writer](../src/storage.rs) | Coalesce immutable snapshots, replace changed files and report failures | A newer save must win, including shutdown. |

[Startup](../src/main.rs) locks the [profile](SECURITY.md), registers fonts and restores visible bounds (preserving windowed bounds when maximized). The [native tray and global shortcut](../src/tray.rs) share one foreground command queue with in-app actions. [Close, Quit and Quick Composer](FRONTEND.md#window-platform-and-assets) share one main `UtterApp`; hiding does not release the profile or stop active jobs.

`UtterApp::new` loads settings and chats and connects input observers. `Drop` cancels jobs, cleans previews, flushes state synchronously and shuts down the owned Tokio runtime without waiting for blocked tool I/O. After GPUI stops, `main` shuts down the tray, joins the state writer (`storage::shutdown_writer()`), closes the bounds-debounce gate, writes the latest bounds and joins that writer before releasing the profile lock. [Shutdown errors](../src/shutdown.rs) appear only after the writers stop.

For a change confined to one layer, go directly to its guide. [Development](DEVELOPMENT.md) maps each area to focused tests.
