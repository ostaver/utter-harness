# 0001 · Route asynchronous results by chat and generation

**Status:** Implemented

**Problem.** A user can switch tabs during an answer or stop and retry in the same chat. The original stream may still deliver a final event.

**Decision.** Carry the originating chat ID and generation token. Check both before applying a batch or settling the turn. Keep the resolved provider route through tool rounds. See [completion handling](../../src/ui/completion.rs) and [generation tracking](../../src/ui/generation.rs).

**Trade-off.** Routing by the visible tab would misdirect background answers. Chat ID alone would allow a stopped run to finish its replacement. Explicit identities require checks at asynchronous handoffs, including approval and cancellation.

**Verify.** Run the [late-event scenario](../TESTING.md#multi-step-checks) both within one chat and across two tabs.
