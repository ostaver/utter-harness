# Build, test and measure

Run commands from the repository root. Use stable Rust (edition 2024) and the checked-in [lockfile](../Cargo.lock). The [manifest](../Cargo.toml) defines a single desktop binary. Official GitHub Releases (`.github/workflows/release.yml`) build with `UTTER_OFFICIAL_BUILD=1`; local source builds and manual package workflows omit it and show the `DEVELOPMENT` header badge.

[Regression scenarios](TESTING.md) · [Performance comparisons](PERFORMANCE.md)

## Platform status

| Platform | Prerequisites and troubleshooting |
|---|---|
| Windows — [CI](../.github/workflows/check.yml) | Use the MSVC toolchain, C++ Build Tools and Windows SDK. In a Developer PowerShell (or after invoking `vcvars64.bat`), `where.exe link.exe` should find MSVC before Git/MSYS. If release shaders fail, locate `fxc.exe` in the SDK and set `GPUI_FXC_PATH` to its full path. Use [Package Windows](../.github/workflows/package-windows.yml) (or [scripts/package-windows.ps1](../scripts/package-windows.ps1)) to build a portable `.zip`, bundled license notices and checksums. |
| macOS — native verification pending | The [macOS job](../.github/workflows/check.yml) checks full Xcode and Metal and runs a locked build and isolated tests. The manifest enables `gpui_platform/font-kit` on macOS. Use [Package macOS](../.github/workflows/package-macos.yml) (or [scripts/package-macos.sh](../scripts/package-macos.sh) on a Mac) to build a `.app` (with bundled license notices), `.dmg`, and `.zip` (`universal`, `arm64`, or `x86_64`). Still verify visible text and window behavior on a Mac; compilation alone isn't proof. |
| Linux — native verification pending | The [Linux job](../.github/workflows/check.yml) runs a locked build and isolated tests on Ubuntu 24.04. The manifest enables `gpui_platform` `wayland` and `x11` features on Linux. GPUI needs Wayland/X11/Vulkan/fontconfig development libraries (`libwayland-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libx11-xcb-dev`, `libvulkan-dev`, `libfontconfig1-dev`, `libssl-dev`, `libgtk-3-dev`) and a running Wayland or X11 session at runtime. Use [Package Linux](../.github/workflows/package-linux.yml) (or [scripts/package-linux.sh](../scripts/package-linux.sh)) to test and package an Ubuntu 24.04 `x86_64` `.tar.gz` bundle with license notices; still verify visible rendering on a Linux desktop. |

## Where to make a change

For a slash command, register its ID and trigger in [commands.rs](../src/commands.rs), handle it in [UtterApp](../src/ui/app.rs), and wire its menu description in [composer.rs](../src/ui/composer.rs) and [app_text.rs](../src/app_text.rs). Test prefix matching, arguments and submission while editing with `slash_commands` and `draft_tests`.

For other extensions see [add a control](FRONTEND.md#add-a-control), [add a tool](HARNESS.md#adding-a-tool) or [connect a provider](BACKEND.md#provider-contract).

## Isolated checks

Use a **fresh Windows PowerShell 5.1 session**. This setup redirects temporary files and state, skips personal `.env` files and removes inherited provider keys from this process. Keep this session open for the checks below.

```powershell
$tmp = Join-Path $PWD ("target\test-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path "$tmp\state" -Force -ErrorAction Stop | Out-Null
$env:TEMP = $tmp; $env:TMP = $tmp; $env:UTTER_STATE_DIR = "$tmp\state"
$env:UTTER_ENV_FILE = "$tmp\missing.env"
foreach ($name in 'API_KEY','ABL_API_KEY','SUBQ_API_KEY','TAVILY_API_KEY') {
    Remove-Item "Env:$name" -ErrorAction SilentlyContinue
}
```

For a focused check, run `cargo test --locked completion_http` or substitute a filter below. Confirm at least one test ran. Use `cargo test --locked -- --list` to find others. Tests live beside modules and in [src/tests.rs](../src/tests.rs).

| Change | Example filters (one per invocation) |
|---|---|
| Provider, SSE, generation | `provider_credentials`, `test_sse`, `completion_http`, `generation::tests` |
| Documents, history, profile | `test_attachments`, `test_book`, `test_compaction`, `storage::tests` |
| Permissions, tools, approvals | `harness::`, `test_restore_backup`, `test_sanitize_tool_pairing` |
| Input, search, rendering | `draft_tests`, `test_text_buffer`, `sidebar_search`, `cache_tests`, `motion_tests` |

Before integrating code, run the CI checks in order. Stop on failure; PowerShell 5.1 doesn't stop automatically on a nonzero native exit.

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Use `cargo run --locked` for a desktop check. Verify changed flows with disposable content at minimum width and normal size. For network scenarios use a loopback provider with dummy credentials. **Don't run all ignored tests:** `subq_savant_live_smoke` makes a billable external request. Run `cargo test --locked subq_savant_live_smoke -- --ignored` only with explicit permission and dedicated credentials.

After closing the app, remove only this session's generated directory with `Remove-Item -LiteralPath $tmp -Recurse -Force`, then close the shell.

For a local Find comparison run `cargo test --locked thread_find_streaming_work_vs_full_scan -- --nocapture`. It compares results and row visits against a full scan through unchanged frames and streaming updates. Timings describe the search routine, not desktop frame rate.

## Measure Windows performance

```powershell
cargo build --release --locked
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\measure.ps1 -Exe target\release\utter-harness.exe
```

[The script](../scripts/measure.ps1) launches its own isolated profiles and loopback SSE fixture. Leave the desktop available and pointer off the window. Compare `target/measure-<id>/results.md` on the same hardware, scale and build settings: idle CPU, minimized frames, streaming p95 and long-chat switch time. CPU is relative to one core. `N/A`, missing streams or unexpected active tabs mean **no valid sample**, not zero cost.

For a manual trace set `UTTER_PERF_LOG` to a writable absolute path before launch. [Frame logging](../src/perf.rs) appends timestamps and durations. `metric` JSON lines contain prediction counter increments (`prediction.requests`, `prediction.shown`, `prediction.resolved`) and histogram observations in milliseconds (`prediction.duration`, `prediction.accept.delay`). Labels include route/model, outcome, choice count or final zero-based rank, never prompts or suggested text. Leave it unset for normal use.
