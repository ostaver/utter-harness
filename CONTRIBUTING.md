# Contributing to Utter Harness

Thanks for your interest in contributing to Utter Harness. This guide covers how issues and pull requests are handled, how to set up a local build, and the rules every change needs to follow.

## Before you start

1. **Read the owning guide for your area** — see the reading map in [AGENTS.md](AGENTS.md):
   - Cross-module work: [Architecture](docs/ARCHITECTURE.md)
   - UI, input, rendering, or shortcuts: [Frontend](docs/FRONTEND.md)
   - Any layout, typography, color, icon, or motion change: [Identity](IDENTITY.md) **and** [Frontend](docs/FRONTEND.md)
   - Providers, streaming, context, documents, or storage: [Backend](docs/BACKEND.md)
   - Tools, permissions, shell execution, or restores: [Harness](docs/HARNESS.md)
   - Credentials, exports, imports, or file access: [Security](docs/SECURITY.md)
   - Building, testing, and profiling: [Development](docs/DEVELOPMENT.md)
2. **Search existing issues and PRs** before opening a new one.
3. **Open an issue first for non-trivial changes** — new tools, provider integrations, visual redesigns, or architectural changes should be aligned before you invest significant time. Small bug fixes, typo fixes, and targeted test improvements can go straight to a PR.

## Issue guidelines

Use the provided [issue templates](.github/ISSUE_TEMPLATE/) so reports have the details maintainers need:

- **Bug reports:** include app version (or commit SHA), OS/architecture, provider mode, minimal reproduction steps, and expected vs. actual behavior.
- **Feature requests:** describe the underlying problem first, how it fits Utter Harness's local-first and visually quiet design, and any alternatives you considered.
- **Security vulnerabilities:** never post them in a public issue — follow [SECURITY.md](SECURITY.md) to report privately via GitHub Security Advisories.
- **Privacy:** never paste API keys, OAuth tokens, `.env` files, or private conversations into issues or screenshots.

## Pull request rules

- **Keep PRs focused.** One bug fix or one well-scoped feature per PR makes review faster and safer. Avoid mixing unrelated refactors or formatting churn with behavior changes.
- **Respect core invariants.** Keep GPUI responsive, never leak credentials into state/logs/shell environments, keep all path resolution inside `PermissionEngine`, and follow the storage and shutdown contracts summarized in [AGENTS.md](AGENTS.md).
- **Follow the visual identity and copy rules.** Any UI change must use `UtterTheme` tokens from [src/theme.rs](src/theme.rs), respect Contrast and Motion settings (`Full`, `Balanced`, `None`), and put user-facing copy in [src/app_text.rs](src/app_text.rs) so DevTerms stays intact.
- **Update documentation when behavior changes.** Update the owning guide in `docs/`, [README.md](README.md), and [CHANGELOG.md](CHANGELOG.md) under `Unreleased` when user-facing behavior or workflows change.
- **Keep `Cargo.lock` in sync.** Do not add heavy dependencies without justification; run checks with `--locked`.
- **AI-assisted contributions.** Using AI coding tools is welcome, provided you follow [AGENTS.md](AGENTS.md) and personally review, understand, and test every line you submit. Unreviewed or unverified PRs may be closed without review.

## Local setup and required checks

Install stable Rust (edition 2024) and your platform's native build prerequisites documented in [Development](docs/DEVELOPMENT.md#platform-status).

Always run tests in an **isolated profile** so they never touch your personal `%LOCALAPPDATA%\Utter-Harness` profile, `.env`, or API keys.

### Windows (PowerShell 5.1)

Do not chain commands with `&&` or `||` in Windows PowerShell 5.1. Run each check and confirm it exits cleanly:

```powershell
$tmp = Join-Path $PWD ("target\test-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path "$tmp\state" -Force -ErrorAction Stop | Out-Null
$env:TEMP = $tmp; $env:TMP = $tmp; $env:UTTER_STATE_DIR = "$tmp\state"
$env:UTTER_ENV_FILE = "$tmp\missing.env"
foreach ($name in 'API_KEY','ABL_API_KEY','SUBQ_API_KEY','TAVILY_API_KEY') {
    Remove-Item "Env:$name" -ErrorAction SilentlyContinue
}

cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Remove `$tmp` after closing the app or finishing tests:

```powershell
Remove-Item -LiteralPath $tmp -Recurse -Force
```

### macOS and Linux (sh / bash / zsh)

```bash
tmp="$(mktemp -d "${TMPDIR:-/tmp}/utter-tests.XXXXXX")"
export TMPDIR="$tmp"
export UTTER_STATE_DIR="$tmp/state"
export UTTER_ENV_FILE="$tmp/missing.env"
mkdir -p "$UTTER_STATE_DIR"
unset API_KEY ABL_API_KEY SUBQ_API_KEY TAVILY_API_KEY

cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked

rm -rf "$tmp"
```

### Desktop verification

- For UI, layout, shortcut, theme, or interaction changes, launch the app with `cargo run --locked` against an isolated profile and verify the changed flows at both minimum and normal window sizes.
- Use loopback stubs and dummy credentials for network tests — **never** use personal accounts or live billable providers by default, and do **not** run ignored live-smoke tests (`subq_savant_live_smoke`) in routine verification.
- In your PR description, list the checks you ran, the OS you verified on, and any platform or manual steps you could not verify.

## Code of Conduct and licensing

Participation in this project is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

By submitting a contribution, you agree that your work will be licensed under the [MIT License](LICENSE). Bundled fonts remain under their respective SIL Open Font License 1.1 terms in `assets/system/fonts/`.
