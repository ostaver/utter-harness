# Utter Harness

A native desktop app for chatting with AI models, studying documents and running local tools with your approval. Conversations live on your machine. **Inference runs at the provider you configure** — there's no separate Utter server or database to install.

## Getting started

**Download a pre-built binary** from [GitHub Releases](https://github.com/ostaver/utter-harness/releases) (Windows `x86_64` `.zip`, macOS Universal `.dmg`/`.zip`, Linux `x86_64` `.tar.gz`, each with SHA-256 checksums). Release builds are not code-signed or notarized yet: on Windows click **More info → Run anyway** in SmartScreen; on macOS allow the app in **System Settings → Privacy & Security → Open Anyway**; on Linux run inside a Wayland or X11 session with Vulkan drivers.

**Or build from source** (Windows):

1. Install stable Rust (MSVC toolchain), Visual Studio C++ Build Tools and the Windows SDK. From the repository root, run:

   ```powershell
   cargo run --release --locked
   ```

2. Open **Providers** during first launch or in Settings. Choose **ChatGPT plan** to sign in with an eligible Plus or Pro account, **Local** to use your own model server, or **API Key** to connect a preset or custom base URL. Set the URL before entering the key. If you change provider origin, enter the key again.
3. Pick a model and send a message. Tools are off by default; you don't need to trust a folder to chat.

### Chat with a local model

1. Start Ollama with a chat model installed, or run llama.cpp with a model loaded on port 8080.
2. During setup or in **Settings → Providers**, select **Local** and choose **Ollama** or **llama.cpp**. Utter lists models from the running server. Select a model to use it immediately. No API key is needed.
3. Send a message. Click the model name in the chat header to see context usage and the active window. Ollama reports the allocated window once the model loads.

Use **Refresh Models** after installing a model or restarting the server. For an existing custom endpoint, you can still set `API_BASE_URL` and `MODEL` in a fresh shell before running `cargo run --locked`.

Prefer a file? Copy [`.env.example`](.env.example) to `%LOCALAPPDATA%\Utter-Harness\.env`, fill in `API_KEY`, then restart. See [provider configuration](docs/BACKEND.md#configuration) for ChatGPT OAuth, API-key overrides, custom endpoints and SubQ Savant.

Windows, macOS and Linux are built and tested in [CI](.github/workflows/check.yml). See [build notes](docs/DEVELOPMENT.md) for prerequisites, troubleshooting and native desktop verification status.

## Working with chats

| To… | Use… |
|---|---|
| Send / insert a newline | `Enter` / `Shift+Enter`. With **Send on Enter** off, use `Ctrl+Enter` to send. |
| Start a chat / close a tab | `Ctrl+K` or `Ctrl+T` / `Ctrl+W`. Closing removes the tab while keeping its history and any active background run. |
| Switch tabs | `Ctrl+Tab` / `Ctrl+Shift+Tab`, or `Ctrl+1`–`Ctrl+9`. Other tabs can keep streaming. |
| Command palette & Quick Composer | `Ctrl+Shift+P` switches chats, runs slash commands, toggles themes/contrast, or jumps to Settings. `Alt+Space` (Windows) or `Option+Space` (macOS) opens the Quick Composer overlay. |
| Search & organize | Sidebar supports pinned chats, folders/tags, and searching chat titles, messages, thinking, attachment names, tool details, and optionally indexed `/book` document bodies; `Ctrl+F` filters the current thread. |
| Branch a conversation | Fork a thread from any message to try a different prompt or model without losing the original branch. |
| Study a document | Enter `/book` **before** attaching a PDF, EPUB, DOCX, PPTX or text file (`/book off` leaves book mode). **Book Index** shows whether your documents are indexing, ready or need a retry. You can send an ordinary question while indexing; Study and Quiz require a ready index. |
| Run a [verified goal](docs/HARNESS.md#goals) | `/goal <objective>` plans checks, works and reviews the evidence. Use `/goal` to inspect, `/goal pause`, `/goal resume`, `/goal edit`, `/goal verify`, `/goal budget 200k` or `/goal off`. |
| Switch model or effort | `/switch [model\|reset]` switches the model for the current session only without changing Settings (or opens the model picker with no args). `/effort [auto\|low\|medium\|high\|max]` sets or cycles reasoning effort. |
| Recover an answer | Continue a partial response or Retry. A failed retry keeps the original answer. |
| Start a chat | **Settings → General → Chat Starters** shows editable ideas from the [local library](docs/FRONTEND.md#lists-search-and-rendering). **Personalized starters** favors recurring tasks without a model request. |
| Predict the next message | **Settings → General → Predictive Typing** is on by default. After a reply, an empty composer can trigger another **billable** request to the same provider. Press **Tab** or **Right** to insert the dim suggestion without sending. Enable alternatives for up to four choices; press **Tab** again to switch. `/stats` opens reported token totals. |
| Check context and usage | Click the three-bar context meter (`///`) in the composer to open the context window and provider usage popover; click outside or press `Esc` to close. `/usage` (or `/stats`) opens the full usage and 53-week activity dashboard (`/usage accounts` opens Providers). |
| Invoke local skills | Type `/` in the composer to query discovered local `SKILL.md` files alongside slash commands and inject the selected skill directly into context. |
| Check for updates | Open **Settings** to check GitHub Releases and apply verified updates in-app. Non-official source builds show a `DEVELOPMENT` badge in the header. |
| Make room in context | `/compact [focus]` asks the provider to summarize earlier turns. It doesn't delete the local transcript. |
| Manage a chat | `/new`, `/rename [title]`, `/export` (Markdown). Deleting a chat offers Undo for six seconds; hovering over the notice pauses the countdown. |
| Change appearance | `/theme light`, `dark`, `midnight` or `auto`. **Settings → General → Contrast → On** adds hairline edges, dividers and focus rings; **Off** (default) separates surfaces by fill and shadow only. In **Settings → General → Motion**, choose **Full** for all effects, **Balanced** for shorter, quieter transitions, or **None** for instant changes and steady carets. |
| Back out | `Esc` dismisses the top overlay, denies an active-chat approval, cancels loading or editing, or stops streaming in the active chat. `Enter` confirms a restore review. |

English is the default. **Settings → General → Language → DevTerms** shows stable message keys and named placeholders for translation work. Language-pack downloads are not available yet.

Drafts and staged attachment chips are stored per tab. While files load, keep typing or press `Esc` to cancel the batch after closing overlays. Your prior draft stays intact. When loading finishes, send explicitly.

The composer shows remaining text capacity. **Partial** means only the beginning of that file is included. Empty files and files with no space left are skipped; successful files stay attached. To include more text, remove the affected files, enter `/book`, then reattach them. If a mode change would shorten a staged file, Send keeps the draft and asks you to switch back or remove files.

## Before enabling tools or sharing a chat

**Web search & browsing** is always enabled (no trusted folder needed): ChatGPT mode uses OpenAI's built-in search plus local page fetching (`web_fetch`), and API Key mode uses local `web_search` and `web_fetch`.

In **Settings → Agent Harness**, add only folders you trust. When you enable agent tools, [YOLO auto-approval](docs/HARNESS.md#permission-order) is on by default. Turn it off to review unmatched tool calls before they run. Trusted folders constrain file tools and the shell's starting directory. **The shell runs as your OS user, not in a sandbox.** Optional stdio MCP servers can be configured under `"mcpServers"` in `<data_dir>/mcp.json` via **Settings → Agent Harness → MCP servers** and run only while agent tools are enabled.

Prompts, selected document content, images and tool results can reach the provider. JSON exports can include attachments, tool output and local paths. Neither JSON nor Markdown is automatically scrubbed of sensitive conversation content. Read [privacy, backups and recovery](docs/SECURITY.md) before sharing.

## How it's built

| Layer | Technology and guide |
|---|---|
| [Frontend](docs/FRONTEND.md) | Rust + GPUI, Direct3D 11 on Windows, [visual design and motion](IDENTITY.md) |
| [Backend](docs/BACKEND.md) | In-process Rust + Tokio, Reqwest, OpenAI-compatible HTTP and server-sent events |
| Documents | `lopdf`, `zip`, `quick-xml`, local BM25 search; `pulldown-cmark` for rendered Markdown |
| [Agent harness](docs/HARNESS.md) | Rust permission engine, filesystem tools, PowerShell or `sh` |
| [Storage](docs/SECURITY.md) | Local JSON files; Windows DPAPI for saved provider keys |

[Architecture](docs/ARCHITECTURE.md) · [Build, test and measure](docs/DEVELOPMENT.md) · [Agent instructions](AGENTS.md)

## Contributing and security

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for issue and pull request rules, isolated test commands, and UI/copy guidelines. Community participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

- **Report a bug or request a feature:** use the [GitHub issue templates](.github/ISSUE_TEMPLATE/).
- **Report a security vulnerability:** follow [SECURITY.md](SECURITY.md) to report privately via GitHub Security Advisories — never open a public issue.
- **Release history:** see [CHANGELOG.md](CHANGELOG.md).

## License

Utter Harness is released under the [MIT License](LICENSE).

The bundled typefaces are not covered by that license: [Inter](assets/system/fonts/OFL-Inter.txt) by The Inter Project Authors and [JetBrains Mono](assets/system/fonts/OFL-JetBrainsMono.txt) by JetBrains are each distributed under the SIL Open Font License 1.1. Their license texts ship alongside the font files in `assets/system/fonts/`.
