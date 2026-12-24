# Security Policy

## Supported versions

Security fixes are applied to `main` and shipped in the latest release line:

| Version | Supported |
|---|---|
| `0.3.x` | Yes |
| `< 0.3.0` | No |

## Reporting a vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Instead, report vulnerabilities privately through [GitHub Security Advisories](https://github.com/ostaver/utter-harness/security/advisories/new).

Please include:

- Affected Utter Harness version (or commit SHA) and operating system
- Clear reproduction steps or a minimal proof of concept
- Expected security impact (e.g. credential exposure, SSRF, path escape)
- Any suggested mitigation or fix, if you have one

Do **not** attach real API keys, OAuth tokens, `.env` files, or private conversations.

We aim to acknowledge reports within 72 hours and coordinate a fix and disclosure timeline with you before publishing details.

## Scope and threat model

See [docs/SECURITY.md](docs/SECURITY.md) for the full privacy, credential, tool-approval, and recovery documentation.

### In scope

- Leakage of API keys, OAuth tokens, or secrets into `state.json`, conversation files, exports, logs, debug output, or child shell environments
- Bypasses of provider origin binding or DPAPI / `0600` secret storage protections
- Path traversal, symlink/reparse-point escapes, or permission-rule (`Deny`/`Ask`) bypasses in local file tools
- SSRF, credential-in-URL, or redirect-pinning bypasses in `web_fetch`
- Prompt-injection bypasses that smuggle out-of-band `ModelMessage.images` payloads or silently overwrite conversations on import

### Out of scope (by design)

- **Shell commands are not OS-sandboxed.** As documented in [docs/SECURITY.md](docs/SECURITY.md) and [docs/HARNESS.md](docs/HARNESS.md), trusted folders constrain path arguments and the shell's starting directory, and tool approvals are a confirmation boundary — not a container or OS sandbox. Once a shell command runs (approved, allowed by rule, or under default YOLO mode), it executes with the current OS user's permissions.
- **Unscrubbed chat exports.** Markdown and JSON exports intentionally preserve conversation content (excluding settings and key stores) and are not automatically redacted.
- **Unsigned/unnotarized release warnings** (Windows SmartScreen / macOS Gatekeeper) while code-signing certificates are not yet configured.
