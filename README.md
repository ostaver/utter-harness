<p align="center"><img src="assets/system/apple-touch-icon.png" width="88" alt=""></p>
<h1 align="center">Utter Harness</h1>
<p align="center"><strong>Chat with a model, study a book, or put an agent to work in your project.</strong></p>
<p align="center">Rust + GPUI · Windows · macOS · Linux</p>
<p align="center">
  <a href="https://github.com/ostaver/utter-harness/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/ostaver/utter-harness?colorA=222222&amp;colorB=5368cc"></a>
  <a href="https://github.com/ostaver/utter-harness/actions/workflows/check.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/ostaver/utter-harness/check.yml?label=CI&amp;colorA=222222"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-398565?colorA=222222"></a>
</p>

[Download](https://github.com/ostaver/utter-harness/releases) · [First chat](#first-chat) · [Try a workflow](#try-a-workflow) · [Shortcuts](#working-with-chats) · [Documentation](#how-its-built) · [Changelog](CHANGELOG.md)

Utter is a native desktop app. Keep a research thread open while another chat works on a project, or branch at any message to compare two models on the same question. Each tab has its own draft. Your history lives on your machine.

**You choose where inference runs.** Connect a ChatGPT plan, use an API key, or run a local model. There's no Utter server or database to install.

## Getting started

Download the archive and matching SHA-256 checksums from [GitHub Releases](https://github.com/ostaver/utter-harness/releases). Verify the archive before opening it. Builds aren't code-signed or notarized yet.

| Platform | Package | Launch |
|---|---|---|
| Windows x86_64 | `.zip` | Extract the archive and run `utter-harness.exe`. SmartScreen may warn on first launch. |
| macOS Universal | `.dmg` or `.zip` | Move the app to Applications. Check **System Settings → Privacy & Security** if macOS blocks it. |
| Linux x86_64 | `.tar.gz` | Extract and run in a Wayland or X11 session with Vulkan drivers. |

<details>
<summary>Build from source</summary>

Install stable Rust and the [platform prerequisites](docs/DEVELOPMENT.md#platform-status). On Windows, use the MSVC toolchain, Visual Studio C++ Build Tools and Windows SDK. From the repository root:

```sh
cargo run --release --locked
```

Local builds show a `DEVELOPMENT` badge. See [CI](.github/workflows/check.yml) and [native verification status](docs/DEVELOPMENT.md#platform-status) for the distinction between a successful build and a tested desktop.

</details>

## First chat

Open **Providers** during setup or **Settings → Providers** later. You can keep several connections and choose which one to use:

| I have… | Choose | Next step |
|---|---|---|
| A subscription | **Provider subscriptions** in Settings | Sign in with ChatGPT or enter a GitHub Copilot user token or OpenCode Go subscription key. |
| A model running on my computer | **Local** | Choose [Ollama or llama.cpp](#chat-with-a-local-model) and select a loaded model. |
| A provider key | **API Key** | Choose a preset or set a custom base URL **before** entering the key. Re-enter it if you change origin. |

Select a model and send a message. You don't need to trust a folder to chat.

Under **API Key**, choose a preset or **Add custom** for another connection. Each remembers its own key and model. Selecting a saved preset brings it back. To remove a connection, switch to another API connection first, then choose **Remove** under **Other connections** and confirm.

**Connections are shared. Model choices belong to chats.** Set a provider, model and reasoning effort in **Settings → Models → New chats**. Click the model in the composer to change **This chat**, or press **Ctrl+Shift+P** (**⌘⇧P** on Mac) and search for a model. For example, keep Astra on Low as your default, switch one conversation to Grok, then start a new Astra chat while Grok is still working. Returning to the first chat restores Grok, even after restarting.

Checkmarks under **Settings → Providers** show which connection types are configured. **Settings → Usage** shows all connected providers together. Some only report rate limits after a request.

> [!IMPORTANT]
> **Local history doesn't mean offline.** The selected provider can receive chat history, document content and tool results. Web search and page fetching are available even with Agent Harness off. **Settings → General → Predictive Typing** is on by default and can make another billable request after a reply. [See what leaves your device](docs/SECURITY.md#what-leaves-the-device).

### Chat with a local model

Start Ollama with a chat model installed, or load a model in llama.cpp on port 8080. Choose the running server under **Local**. Use **Refresh Models** after installing a model or restarting the server. Click the model name in the chat header to inspect the context window; Ollama reports the allocated window once loaded.

For custom endpoints, set `API_BASE_URL` and `MODEL` in a fresh shell. On Windows you can also copy [`.env.example`](.env.example) to `%LOCALAPPDATA%\Utter-Harness\.env`, fill in `API_KEY` and restart. [Provider configuration](docs/BACKEND.md#configuration) covers overrides and authentication.

## Try a workflow

### Compare two answers without starting over

Ask a question, then branch from the same message. Run `/switch` in the branch to choose another model without changing your default. Use `Ctrl+Tab` to compare the replies as they stream. Switching providers can send earlier context to the new provider.

### Study a long document

Enter `/book` **before** attaching a PDF, EPUB, DOCX, PPTX or text file. Ask a question while the local index builds. When **Book Index** says it's ready, try **Study** or **Quiz**. Study can send the entire text to the provider. Enter `/book off` to leave book mode.

### Give a project a goal

> [!WARNING]
> Agent Harness starts disabled. When enabled, **YOLO auto-approval is on by default**. Turn it off in **Settings → Agent Harness** to review unmatched calls. Trust only the project folder you need. The shell runs as your OS user, **not in a sandbox**.

Try this in a disposable project with a README:

```text
/goal Check the README's relative links against files in this project. Report missing targets with evidence. Do not edit files.
```

Utter plans checks, works through them and asks a reviewer to compare the answer with the transcript. Read the cited evidence: the reviewer can't inspect the filesystem itself. A request not to edit files isn't a permission rule. Goals can make multiple requests and keep working in background tabs. Use `/goal pause` to stop work and `/goal` to inspect progress. [Goal budgets](docs/HARNESS.md#goals) · [Permission rules](docs/HARNESS.md#permission-order)

## Working with chats

After a response finishes, open **Changes** in the chat header to inspect the agent’s recorded edits by turn. **Accept** marks a write reviewed; it’s already on disk. **Revert** undoes one write. **Restore turn** includes accepted writes and removes files the agent created. Review the paths before confirming. See [what’s tracked and how restore works](docs/HARNESS.md#writes-and-restore).

<details>
<summary>Keyboard shortcuts, slash commands and settings</summary>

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
| Switch model or effort | `/switch` opens the chat picker. `/switch model` selects a model on this chat’s provider; `/switch reset` returns to the default. `/effort [auto\|low\|medium\|high\|max]` sets or cycles this chat’s reasoning effort. |
| Recover an answer | Continue a partial response or Retry. A failed retry keeps the original answer. |
| Start a chat | **Settings → General → Chat Starters** shows editable ideas from the [local library](docs/FRONTEND.md#lists-search-and-rendering). **Personalized starters** favors recurring tasks without a model request. |
| Predict the next message | **Settings → General → Predictive Typing** is on by default. After a reply, an empty composer can trigger another **billable** request to the same provider. Press **Tab** or **Right** to insert the dim suggestion without sending. Enable alternatives for up to four choices; press **Tab** again to switch. `/stats` opens reported token totals. |
| Check context and usage | Click the three-bar meter (`///`) in the composer → [Inspect context](docs/FRONTEND.md#frames-and-tasks) to compare estimated input with the last prepared request or exclude history sources for this chat until restart. `/usage` (or `/stats`) opens the full usage and 53-week activity dashboard (`/usage accounts` opens Providers). |
| Invoke local skills | Type `/` in the composer to query discovered local `SKILL.md` files alongside slash commands and inject the selected skill directly into context. |
| Check for updates | Open **Settings** to check GitHub Releases and apply verified updates in-app. Non-official source builds show a `DEVELOPMENT` badge in the header. |
| Make room in context | `/compact [focus]` asks the provider to summarize earlier turns. It doesn't delete the local transcript. |
| Manage a chat | `/new`, `/rename [title]`, `/export` (Markdown). Deleting a chat offers Undo for six seconds; hovering over the notice pauses the countdown. |
| Change appearance | `/theme light`, `dark`, `midnight` or `auto`. **Settings → General → Contrast → On** adds hairline edges, dividers and focus rings; **Off** (default) separates surfaces by fill and shadow only. In **Settings → General → Motion**, choose **Full** for all effects, **Balanced** for shorter, quieter transitions, or **None** for instant changes and steady carets. |
| Back out | `Esc` dismisses the top overlay, denies an active-chat approval, cancels loading or editing, or stops streaming in the active chat. `Enter` confirms a restore review. |

</details>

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

### Documentation

| Task | Start here |
|---|---|
| Follow a turn from input to disk | [Architecture](docs/ARCHITECTURE.md) · [Decision records](docs/DECISIONS/README.md) |
| Inspect a profile or recover a chat | [Storage](docs/STORAGE.md) · [Recovery](docs/SECURITY.md#recover-safely) |
| Review permissions and data flows | [Threat model](docs/THREAT_MODEL.md) · [Security](docs/SECURITY.md) |
| Validate a change | [Regression matrix](docs/TESTING.md) · [Performance comparisons](docs/PERFORMANCE.md) |

## Contributing and security

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for issue and pull request rules, isolated test commands, and UI/copy guidelines. Community participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

- **Report a bug or request a feature:** use the [GitHub issue templates](.github/ISSUE_TEMPLATE/).
- **Report a security vulnerability:** follow [SECURITY.md](SECURITY.md) to report privately via GitHub Security Advisories — never open a public issue.
- **Release history:** see [CHANGELOG.md](CHANGELOG.md).

## License

Utter Harness is released under the [MIT License](LICENSE).

The bundled typefaces are not covered by that license: [Inter](assets/system/fonts/OFL-Inter.txt) by The Inter Project Authors and [JetBrains Mono](assets/system/fonts/OFL-JetBrainsMono.txt) by JetBrains are each distributed under the SIL Open Font License 1.1. Their license texts ship alongside the font files in `assets/system/fonts/`.
