# Profile storage and migrations

**Recovering a real profile?** Quit Utter completely, preserve the entire directory privately and follow [Recover safely](SECURITY.md#recover-safely). Do not remove `profile.lock` or experiment on the only copy. A chat export is not a profile backup.

[Profile files](SECURITY.md#profile-files) lists paths, contents and credential protections. Resolve the directory through `storage::data_dir()`. For experiments, use the [isolated profile](DEVELOPMENT.md#isolated-checks), never a trusted project directory.

## Conversation lifecycle

| Stage | What the application holds | What must survive |
|---|---|---|
| Startup | Lightweight state in `state.json`; closed canonical chats can load as metadata and usage rollups | Full message bodies and attachments remain in `conversations/*.json` |
| Open or edit content | `load_conversation` materializes the record | A failed read must not turn into a successful empty overwrite |
| Edit metadata while closed | The unloaded record may have a new title, tags or folder | Merge metadata into the on-disk record; never serialize the stub as the complete chat |
| Queue a save | Shared `Arc<Conversation>` snapshots | Later edits must not mutate an already queued snapshot |
| Unload | `unload_if_saved` checks that the exact snapshot is known to be on disk | A pending or same-length edit is not proof of persistence |

[Backend save guidance](BACKEND.md#saving-a-change) covers mutation APIs, search revisions and streaming reads. The serialized types live in [models.rs](../src/models.rs); the reader and writer live in [storage.rs](../src/storage.rs).

## Write ordering and failure

`save_state_ordered` can coalesce queued snapshots. Under the save lock, `save_state_with_gen` rejects work older than the last written generation or the latest synchronous save. A delayed queue entry must not undo a shutdown save, even if that final save encountered an error.

The writer validates the snapshot before applying file changes. It tracks managed files and saved identities separately from the in-progress transaction. Write changed conversations before lightweight state and prune only managed files. Transaction rollback on a reported error is not a guarantee against power loss across multiple files.

On Quit, `save_state_now` performs the final synchronous state write. [Shutdown](ARCHITECTURE.md) joins the state and window-bounds writers before releasing the profile lock. A lock error is not evidence that the lock file is stale.

## Migrations and imports

Chat files save a model, reasoning effort, reference to a global connection, and optional per-chat tool approval override (`autoApprove`), not credentials. Chats without a saved selection use the global default until a selection or first new prompt. JSON exports omit routing preferences and per-chat approval overrides, and imports discard them so a file cannot select a local credential or grant executable permissions.

Existing single-provider settings become the current API connection. The next successful save associates keys and origin bindings in `secrets.json` with stable connection IDs in `state.json`. Switching or reordering connections does not change those identities. Back up the whole profile before downgrading: older builds cannot read the multi-connection key map and can discard it on save.

- **Legacy profiles:** inline conversations in `state.json` must load even when `conversations/` does not exist. Exercise both first launch and a second launch after saving. A record read from a legacy source must not be marked as already saved to a canonical file.
- **Credentials:** keep secrets separate from ordinary state. Preserve `secrets.json` and `secrets.pending.json` on read errors. Do not treat an unreadable store as an empty one. Legacy copies may contain plaintext credentials.
- **Chat bundles:** imports are untrusted data, not a way to restore executable permissions. [Import rules](SECURITY.md#sharing-and-importing-chats) cover size limits, backups, conflict resolution and discarded fields. To retain profile settings, preserve the full profile separately.

## Change checklist

For a persisted field change, use synthetic fixtures and [storage tests](TESTING.md). These are acceptance criteria for a change, not a claim that every case is automated.

1. Load an older record without the field. Define its default explicitly and verify the first save and second load preserve unrelated data.
2. Change equal-length text without relying on a timestamp change. Confirm the edit survives restart. Repeat with a metadata-only edit on a closed chat containing an attachment.
3. Put an unrelated file next to managed conversations. Delete a chat, flush, and verify the unrelated file remains.
4. Simulate a failed write in a disposable fixture. Check the warning, recoverable files and successful retry. Delay an older queued save until after a synchronous save and verify the newest contents win.
5. Document compatibility and any irreversible conversion before release. Do not assume an older binary can round-trip newly introduced fields.
