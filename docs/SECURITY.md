# Security and recovery

## What leaves the device?

Attachment extraction and book indexing run locally. Sending a turn can send the system prompt, chat history or summaries, extracted text, images and raw tool results to the selected provider. Book Study may send the entire text. Book Scout can send the query and chapter map; `/compact` sends earlier context for summarization. Retrying with another provider can share prior context with it. Check the [provider and endpoint](BACKEND.md) before sending sensitive material.

[Next-message predictions](BACKEND.md#next-message-predictions) can resend that same context plus the answer to the same provider after a turn. Disable **Predict my next message** in Settings → General to avoid this extra request. Offered text is untrusted, saved locally and included in JSON exports. Review it before sending.

Use HTTPS for remote providers. [Settings keys](../src/models.rs) are bound to scheme, host and effective port, **not** URL path. Clearing a saved key can reactivate an environment key for the same origin. The [HTTP client](../src/api.rs) does not follow redirects.

## Treat content as untrusted

- Documents, imported chats, model replies and tool output can contain misleading instructions. Review links and code. Attached images travel out-of-band in structured `ModelMessage.images` rather than in-band prompt tags, so text content cannot spoof or strip image payloads. [Preview](../src/ui/markdown.rs) opens temporary HTML or SVG files in the system handler, not a sandbox. They may run scripts or contact external sites.
- Trust only necessary folders. Check the full command, working directory, target and diff before approving. A read can expose secrets to the model. Shell commands run with your account’s access, not just inside trusted folders. The [shell](../src/harness/shell.rs) removes `API_KEY`, `ABL_API_KEY`, `SUBQ_API_KEY` and `UTTER_ENV_FILE` from child environments, not other secrets or access to files. See [tool permissions](HARNESS.md).

## Sharing and importing chats

**Neither export is sanitized.** Settings and key stores are excluded, but secrets in content remain. Markdown can include attachment names, summaries, thinking, tool arguments and output. JSON includes full [conversation records](../src/models.rs), including attachment text or image data, diffs and local target and backup paths. Review a copy before sharing.

[JSON exports, pre-import backups and imports](../src/storage.rs) share a 512 MiB file limit. Larger exports fail without replacing an existing file. Older JSON bundles and conversation arrays remain readable. Before changing chats, Utter saves the current conversations to `backups/import-*.json`. If the backup fails or chats change while it runs, nothing is imported. Wait for replies to finish before trying again.

Matching IDs keep the local conversation when it is newer or equal; conflicts require confirmation, and replacement is a separate explicit action rather than a silent overwrite. Successful import stops active generations. It drops system messages, regenerates message and attachment IDs, remaps tool-call pairings and clears tool restore paths and running/restored flags. Text, diffs and attachments remain untrusted context for future turns.

## Profile files

[Storage](../src/storage.rs) uses `UTTER_STATE_DIR` if set, otherwise `Utter-Harness` under the OS local data directory (`%LOCALAPPDATA%` on Windows). Keep the directory private and outside trusted workspaces.

| File | Contents |
|---|---|
| `state.json`, `window.json` | Settings, permissions, tabs and window bounds |
| `conversations/*.json` | Plaintext chats, attachments and tool history |
| `secrets.json`, `secrets.pending.json` | Saved API keys, origin bindings, and Sign in with ChatGPT OAuth tokens; pending migration data |
| `.env` | Optional plaintext configuration |
| `backups/` | Pre-import JSON snapshots and raw file contents from tool edits and overwrites |
| `profile.lock` | Exclusive OS lock held through `save_state_now`, `storage::shutdown_writer()` and bounds-writer join |

Windows protects saved keys with user-scoped DPAPI. Unix writes plaintext credentials with mode `0600`. Keep keys out of new state files and debug output. Legacy state and recovery copies may contain plaintext keys.

## Recover safely

1. Close all instances. For a lock error, check directory access and ownership; don’t delete the lock file. Copy the whole profile privately before repairs.
2. Check for sibling `.corrupt-*.bak` or `.read-error-*.bak` files. Recovery copies are best effort. Fix access first; restore known-good files with the app closed. Try repairs on a copy using `UTTER_STATE_DIR`.
3. If credentials are unreadable, preserve both secret files. Restore access under the original account and restart to re-enable credential saves.

For [tool restores](../src/harness/fs_write.rs), save current work separately before reverting. Backups rotate, and a safety copy can fail or be skipped for large files. Review any warning before proceeding.
