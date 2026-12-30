# Architecture decision records

These short records explain constraints behind the [current architecture](../ARCHITECTURE.md). They describe the implementation retrospectively, not a roadmap or a claim about past deliberations.

| Record | Constraint |
|---|---|
| [0001 · Run identity](0001-run-identity.md) | A tab selection cannot identify an asynchronous result. |
| [0002 · Profile writes](0002-profile-writes.md) | A delayed snapshot cannot replace a newer synchronous save. |
| [0003 · Local execution](0003-local-execution.md) | Workspace checks and approval do not isolate a process. |

For a new decision, use the next number and a descriptive filename. State the status, problem, choice, alternative, consequences and how to verify them. Link the owning guide and implementation. If the choice changes, add a replacement record and link both directions instead of silently rewriting the previous rationale.
