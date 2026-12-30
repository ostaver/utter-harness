# Threat model

Use this guide when reviewing changes to data flows or execution privileges. It describes intended boundaries and remaining exposure, not a security certification. [Security and recovery](SECURITY.md) owns the detailed behavior. [Report suspected vulnerabilities privately](../SECURITY.md).

## Who can influence a turn?

The user chooses a provider, workspaces, permissions and optional integrations. Other people may have written the repository instructions, web pages, imported messages, documents, tool descriptions or model replies that enter the turn. Treat all of those as **content**, not authorization. Even a correctly identified provider can return unsafe instructions.

```mermaid
flowchart LR
    Files[Project and attachments] --> Context[Local context builder]
    History[Profile] --> Context
    Context --> Provider[Selected provider]
    Provider --> Calls[Proposed tool calls]
    Calls --> Gate[Permission checks]
    Gate --> Local[File tools, shell and MCP]
    Gate --> Web[Search and public hosts]
    Local --> Results[Untrusted results]
    Web --> Results
    Results --> History
    Results --> Context
```

This is the conversation path. Catalog checks, app updates, account authentication and quota lookups are separate network flows. See [what leaves the device](SECURITY.md#what-leaves-the-device).

## Boundaries and residual risks

| Asset and crossing | Control to preserve | What remains possible |
|---|---|---|
| Provider credentials → HTTP | Bind saved keys to origin; keep credentials out of prompts and exports | A different path on the same origin is not a separate trust boundary. Environment credentials can become active again. |
| Private context → model | Show the selected route and keep it stable during tool rounds | Switching provider on retry can disclose earlier context. Predictions, goals and summaries can send more requests. |
| Project files → tool calls | Resolve the active workspace, check paths again at execution and preserve [permission order](HARNESS.md#permission-order) | Trusted project text can influence model behavior. An allowed read can disclose file contents. |
| Approval → operating system | Match the live run, arguments and decision before dispatch; strip designated child environment variables | YOLO permits unmatched calls. Shell commands and configured MCP programs operate with user privileges, not a filesystem sandbox. |
| Public web → context | Keep fetch destination checks and size limits at each redirect; treat results as untrusted | Search queries and URLs leave the device. Public pages can provide misleading instructions. |
| Imported data → local history | Remove imported authority such as project assignments and restore paths | Remaining text and attachments may still influence later turns. Exports are not scrubbed. |
| Profile → disk or backup | Keep the profile private and outside trusted workspaces; preserve [platform credential protections](SECURITY.md#profile-files) | Chats and backups can contain plaintext secrets. An already compromised user account is outside this boundary. |
| Release → installed application | Restrict download hosts and verify the companion checksum before replacement | A checksum from the same release is not independent proof of publisher identity. |

## Review a change

1. Identify the new input, who controls it and every destination, including logs, caches, exports and follow-up requests.
2. Identify the user action or rule authorizing each effect. Check what happens on denial, cancellation, stale approval and restart.
3. Use a synthetic marker and loopback fixture to check both intended recipients and places the marker must **not** appear. Never use a real secret as a test marker.
4. Add a [regression case](TESTING.md), update the owning guide and state any remaining exposure. For a changed trust boundary, record the decision and trade-off in [decision records](DECISIONS/README.md).
