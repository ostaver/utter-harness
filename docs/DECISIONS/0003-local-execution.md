# 0003 · Distinguish tool approval from process isolation

**Status:** Implemented

**Problem.** The model can request local work based on text from outside the workspace. Checking the shell's starting directory alone cannot constrain everything a child process can do.

**Decision.** Apply [permission rules](../HARNESS.md#permission-order) to calls, resolve file paths and working directories against the active workspace, and recheck before execution. The [shell](../../src/harness/shell.rs) runs under the user's account. Restore consent remains separate.

**Trade-off.** Native tools can use the user's installed environment. Unlike an isolated operating-system account or sandbox, an approved command can reach resources outside the project. Removing selected environment variables does not prevent reading accessible files.

**Verify.** Use the [approval and restore checks](../TESTING.md#choose-a-check). Review changes to child processes against the [threat model](../THREAT_MODEL.md).
