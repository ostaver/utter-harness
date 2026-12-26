# Backend: providers, context and storage

The [desktop controller](ARCHITECTURE.md) calls these Rust modules directly. No backend service needs starting.

## Configuration

Fresh installs default to **Sign in with ChatGPT** (OAuth 2.0 + PKCE dynamic client registration via [chatgpt_auth.rs](../src/chatgpt_auth.rs)). Signing in connects an eligible ChatGPT Plus or Pro plan directly through OpenAI's Responses API (`POST https://api.openai.com/v1/responses`, `store: false`, `stream: true`) without an API key; issued client IDs and OAuth tokens stay encrypted in `secrets.json` and refresh automatically. Existing profiles with saved API keys or `.env` `API_KEY` remain in API Key mode unless you switch in Settings → Providers.

[`.env.example`](../.env.example) lists API-key provider defaults. [EnvConfig](../src/models.rs) reads them at launch, without modifying the process environment.

1. `UTTER_STATE_DIR` selects a profile **before** configuration loads. Set it in the launching process, not in `.env`.
2. `UTTER_ENV_FILE` selects one **absolute** path. If set incorrectly, it does not fall back to other files. Otherwise Utter reads the profile's `.env`. Only debug builds without a profile override fall back to the build-time repository `.env` when the profile file is absent.
3. Process variables override file entries, even when empty. Nonblank in-app overrides take precedence where available. Restart after changing the environment.

| Variables | Purpose |
|---|---|
| `API_BASE_URL`, `API_KEY`, `MODEL` | Primary provider. Use the final API base, including any version prefix. Utter appends `/models` and `/chat/completions`; redirects are disabled. |
| `SYSTEM_PROMPT`, `REASONING_EFFORT`, `STREAM_INCLUDE_USAGE` | Prompt and reasoning defaults. Streaming usage is requested by default (including when blank); set `false` to opt out. Utter retries without the option if a provider explicitly rejects it. |
| `REQUEST_TIMEOUT_MS` | Total completion deadline (clamped to 5,000–1,800,000 ms), including parameter retries. Book mode allows at least 240 seconds. After data begins, a 120-second idle limit also applies. |
| `ABL_API_BASE_URL`, `ABL_API_KEY`, `ABL_MODEL` | Optional alternate route for the Abliterated toggle or a one-off retry. |
| `SUBQ_API_BASE_URL`, `SUBQ_API_KEY`, `SUBQ_MODEL` | Environment-only Savant route. A configured key adds the model to the picker. |

**Missing key after an endpoint change?** Keys are bound to scheme, host and effective port. A saved key bound elsewhere is withheld, not silently replaced by an environment key. Confirm the destination and re-enter the key. Use HTTPS for remote providers. See [credential recovery](SECURITY.md).

## Provider contract

- [Route](../src/provider.rs) prefers an enabled, configured Abliterated override, then a configured Savant model, otherwise the active primary connection (**ChatGPT** via `ApiProtocol::OpenAiResponses` or **API Key** via `ApiProtocol::ChatCompletions`). Keep the chosen route through tool rounds and final synthesis.
- [Model discovery](../src/api.rs) accepts both OpenAI's Sign in with ChatGPT `GET /models` catalog (`models[].slug` with `visibility == "list"`) and standard `data[].id`. The [picker](../src/model_filter.rs) keeps all chat-capable models returned by the provider (including `gpt-5` variants), excludes only non-chat endpoints (embeddings, audio, image generation, moderation, rerank, legacy completions, `subq-snap`), and defaults to `luna-6` (with `medium` reasoning effort) when an OpenAI / ChatGPT provider is configured. A populated picker does **not** prove authentication succeeded. Only the latest refresh may replace the list.
- Chat completions (`POST /chat/completions`) and OpenAI Responses (`POST /responses` with `store: false`, `stream: true`) both use bearer auth and bounded SSE parsing (4 MiB per SSE line or event, 32 MiB per stream, 8 MiB per buffered body). Unsupported `reasoning_effort` / `reasoning`, `temperature`, `stream_options` or `prompt_cache_key` trigger a retry without the rejected parameter, remembered per endpoint and model. When a model rejects a specific reasoning effort tier (for example `medium`), Utter parses any advertised supported tiers, rounds up to the closest higher supported tier (falling back downward only when no higher tier exists), remembers the supported tiers per endpoint and model, and retries automatically. Web search and browsing are always enabled: ChatGPT (`OpenAiResponses`) sends OpenAI's native `{ "type": "web_search" }` alongside local `web_fetch`, appends any unlinked `url_citation` sources at completion, and automatically falls back to the local `web_search` function tool (remembered per endpoint and model) if an endpoint rejects native `web_search`. ChatGPT OAuth tokens refresh proactively before expiry and once on HTTP `401`; plan-sharing errors (`subscription_sharing_usage_limit_exceeded` / `subscription_sharing_user_not_eligible`) surface dedicated notices without blind retries. Transient `502`/`503`/`504`/`529` and `429` (honoring `Retry-After`) perform bounded retries before surfacing a parsed provider error message. `[DONE]` alone can finish Chat Completions text, but streamed tool calls require a tool finish reason (or `response.completed` on Responses API) and valid arguments.

**Adding a provider:** try configuration first. For a distinct route, connect credential binding and redacted `Debug` in `models.rs`, selection in `provider.rs`, discovery in `model_filter.rs` and request differences in `api.rs`. Test origin changes, retry, fragmented responses and tool continuation against a local fixture, not a live account.

**Session Details** (`/stats`) separates cached and uncached input across chat replies and predictions using reported prompt-cache counts. Completion tokens are excluded from both. Missing or inconsistent cache data is not a miss: input with no valid split is shown separately. Older chats without usage data cannot be reconstructed from the transcript.

**Usage dashboard** (`/usage`, [usage.rs](../src/usage.rs)) captures live rate-limit windows from response headers (`x-codex-*` and `x-ratelimit-*`) on every turn, can actively query `https://chatgpt.com/backend-api/wham/usage` when signed in with ChatGPT (refreshing expired OAuth tokens first), and aggregates local conversation history into a Monday-aligned 53-week activity heatmap with request counts, reported tokens and approximate model-rate cost rollups. New messages record `created_at` timestamps; legacy messages without per-message timestamps distribute across their conversation's `created_at..updated_at` span.

## Next-message predictions

With **Predictive Typing** enabled (default), a successful final answer in the selected chat with an empty draft can trigger one extra, billable request. It reuses the resolved route, successful request prefix, tools and reasoning settings, then adds the answer and a prediction instruction. A shared prompt cache key and distinct side session ID allow reuse where supported; a cache hit isn't guaranteed. No tools run, and neither prediction instruction nor reply enters chat history.

Settings → General controls predictions, alternatives (off by default) and the deadline (15,000 ms by default, minimum 1,000). Disabling predictions, changing chats, starting another turn, compacting or [hiding to the tray](FRONTEND.md#window-platform-and-assets) cancels the request. Replies finished while hidden do not trigger predictions. The conversation file records attempts, reported usage, offered replies and insertion ranks. Reopening a chat can restore its latest eligible offer without a new generation. `/stats` shows reported totals, not an estimate of provider charges.

Predictions stay in the originating conversation. [Chat Starters](FRONTEND.md#lists-search-and-rendering) use a separate local library and do not consume prediction results or require provider access.

## What enters the prompt?

[Skills](../src/skills.rs) compose the explicit system prompt. [Compaction](../src/compaction.rs) combines an optional summary with later messages and repairs tool-call pairing. `/compact` sends a bounded transcript for summarization. It keeps the previous context unless the provider confirms a completed, nonempty summary that reduces estimated context use, including the acknowledgement. Blank saved summaries never hide history. Editing a summarized message invalidates its summary.

[Attachment extraction](../src/attachments.rs) applies file, archive and character limits, stopping early once the normal-mode text cap is reached. Images travel out-of-band in structured `ModelMessage.images` (never as in-band prompt tags) and stay outside the text budget. Edit additions must not truncate previously sent files. A draft owns at most one extraction batch; late results cannot change a cancelled or replaced draft. Context token estimates exclude reasoning tokens.

[Book indexing](../src/ui/book_cache.rs) shares jobs by attachment ID and text length; `clear_current()` preserves background chat book jobs. The preview can include staged files; a generation pins only the submitted set. Index failures stay visible until explicit retry or a change to the file set. [Retrieval](../src/book.rs) tolerates skipped cover/blank page markers and chooses full text, targeted chapters or ranked passages. Book Scout can ask the provider to select chapters.

## Saving a change

[Goals](HARNESS.md#goals) belong to a conversation, separately from its summary. Restoring a running or verifying goal pauses it. Planning and review requests are tools-off and do not add synthetic turns to the transcript.

Mutate a chat through `chat_mut` or `Arc::make_mut`; keep `chats_rev` current for sidebar search. Use `schedule_persist()` for frequent edits and `persist()` for discrete changes. [Storage](../src/storage.rs) identifies a saved version by weak reference, not timestamp or length. Seed it only from the canonical file actually loaded. Startup keeps only lightweight metadata and usage rollups (`UnloadedConversationMeta`) for closed canonical conversations, streaming JSON past message bodies and attachments; full records load on demand via `load_conversation` when opened or edited (including `chat_mut` and delete-undo snapshots) and safely unload via `unload_if_saved` only after writes are confirmed and the exact `Arc` matches disk. Saving an edited unloaded stub merges metadata into the on-disk record rather than overwriting messages, and exports, pre-import backups and off-thread sidebar search stream closed chats directly from disk without buffering attachment payloads. Legacy inline `state.json` migrations run even before `conversations/` exists, and unchanged `StoredSecrets` skip redundant DPAPI writes. Write changed conversations before lightweight state, never prune unmanaged files, and keep `save_state_now` as the final shutdown write. Test same-size edits, legacy data and interrupted writes. Recovery warnings stay structured until the frontend displays them. `main` joins `storage::shutdown_writer()` and the final window-bounds writer after `save_state_now` before releasing the profile lock. [Profile layout and recovery](SECURITY.md).
