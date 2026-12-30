# 0002 · Order profile snapshots through shutdown

**Status:** Implemented

**Problem.** Serializing conversations on every foreground change delays interaction. Independent background saves can finish out of order.

**Decision.** Queue shared snapshots for an ordered writer. Compare generations under the save lock, reserve the final synchronous write and keep the profile lock through writer shutdown. See [storage](../../src/storage.rs) and [application shutdown](../../src/main.rs).

**Trade-off.** Coalescing avoids writing every intermediate state, but a queued edit is not yet durable. Unloading must distinguish the exact saved snapshot from an equally sized edit. An error during the final write still needs reporting; an older queued snapshot cannot serve as a silent fallback.

**Verify.** Follow the [storage checklist](../STORAGE.md#change-checklist), especially the delayed save and same-length edit cases.
