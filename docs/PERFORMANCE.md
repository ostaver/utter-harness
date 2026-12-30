# Measuring desktop performance

Use a paired comparison to answer a specific question, such as “Did the new message renderer make streaming slower in long chats?” The baseline is a **measured run of the unchanged revision**, not a target frame rate. This guide ships no hardware-independent timings.

## Capture a baseline

1. Start with a clean checkout of the base revision. Record `git rev-parse HEAD`, `rustc -Vv`, OS, CPU, GPU, RAM, display refresh rate and scale. Use the same machine, power mode, window configuration and build flags for both revisions.
2. Follow [isolated checks](DEVELOPMENT.md#isolated-checks), then run the [Windows release build and measurement commands](DEVELOPMENT.md#measure-windows-performance). Stop on a build failure; a previous executable may still exist.
3. Keep the desktop available and the pointer outside the app. [measure.ps1](../scripts/measure.ps1) drives a small profile and a large one with 500 conversations, a 2,000-message thread and a roughly 4 MB book. The loopback stream removes real provider latency from the comparison.
4. Save each `target/measure-<id>/results.md` with the revision and run number. Warm up once, then collect at least three valid runs per revision. Repeat on the candidate. If results drift, interleave base and candidate runs.
5. Compare like profiles. Report medians **and** ranges across runs. Keep raw reports private until reviewed. A missing stream, wrong active tab or `N/A` invalidates that sample. Record why it failed; never substitute zero.

## Comparison sheet

Copy one table per profile into the change report. Include the two commit IDs, environment, number of valid runs and fixture changes. For a nonzero baseline, relative change is `100 × (candidate − base) / base`. For zero, give the absolute difference.

| Observation | Base median [range] | Candidate median [range] | Investigate first |
|---|---|---|---|
| Idle CPU (% of one core) | — | — | Timers, motion and repeated notifications |
| Minimized frames over the same interval | — | — | Visibility and redraw scheduling |
| Streaming frame p95 (ms) | — | — | Markdown parsing, list layout and cache invalidation |
| Long-chat switch time (ms) | — | — | On-demand reads versus first layout |
| Post-stream working set / private memory (MB) | — | — | Retained conversations, images and rendering resources |

A median of per-run p95s describes the typical run, not the pooled frame distribution. If the difference is small compared with run-to-run variation, collect more samples before claiming an improvement.

## Isolate the cause

- **Slow Find:** in the isolated shell, run `cargo test --locked thread_find_streaming_work_vs_full_scan -- --nocapture`. Check the result and rows visited before comparing durations. This measures [search work](../src/ui/thread_find.rs), not presentation latency.
- **Typing or streaming stalls:** capture a separate [frame trace](DEVELOPMENT.md#measure-windows-performance) for a reproducible interval. Compare the same text with and without fenced code. Keep trace settings identical. Prediction duration is not frame time.
- **Growing memory:** repeat open → scroll → close → settle with the same long thread. Compare settled samples after each cycle, not only the peak. Check whether the conversation is eligible for [unloading](STORAGE.md#conversation-lifecycle). A high working set alone does not establish a leak.
- **Other desktops:** replay the same interactions manually and record platform tooling and units. Keep those results separate from the Windows harness. Note whether the app was visible, minimized or hidden to tray.
