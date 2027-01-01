# Regression testing

Start in a fresh shell with the [isolated test profile](DEVELOPMENT.md#isolated-checks). Keep it open through the checks. Use synthetic documents, a disposable workspace outside the profile and a loopback provider with dummy credentials. Isolation redirects files; it does **not** block network access. Avoid real search, accounts and update requests.

## Choose a check

Run `cargo test --locked FILTER` with one filter below. Confirm the output includes a matching test; a zero-match run can exit successfully. The filters exercise related logic. The desktop scenarios in the last column are separate checks, not claims of automated coverage.

| Change | Filter | Manual regression and pass condition |
|---|---|---|
| Multiple providers | `provider_profiles`, `chat_pick`, `usage::` | Configure two gateways with independent keys. Set Astra Low as default, select Grok in chat A, then start B while A streams. Verify the model, key and effort at each gateway, reopen A after restart, and check Settings → Usage for both. Remove A’s connection and confirm it cannot silently use B. |
| Stream routing | `generation::tests` | Stream distinct markers into two chats. Switch tabs and close one. Reopen it from history. Each transcript contains only its own marker. |
| Stop and retry | `completion_http` | Stop after a partial response. Fail a retry, then succeed. The failed retry preserves the old answer; only the success replaces it. |
| Drafts | `draft_tests` | Stage files in one tab and type in another. Cancel loading in the first. Neither draft moves or sends itself. |
| Document index | `test_book` | Enable `/book` before attaching synthetic text. Check that ordinary questions work during indexing and Study and Quiz wait for readiness. |
| Context inspector | `context_inspector`, `book_readiness` | Exclude a synthetic attachment and a tool exchange. Check the next loopback request omits their markers but retains the question, then use Include all. Compare Last request and Next message and verify another chat is unaffected. |
| Approvals | `harness::` | Disable YOLO and request an unmatched file edit in the disposable folder. Deny it. File contents must remain unchanged. |
| Restore | `test_restore_backup` | Edit a fixture, review the restore and cancel. Confirm no change. Review again and confirm; compare bytes with the original. |
| Agent changes | `fs_write`, `change_diff`, `ui::changes`, `imports_discard_system_messages` | In a disposable trusted folder create a file and edit another twice. Inspect both sides, accept, reopen, and cancel restore. Change a file outside Utter and check the turn is blocked. Restore the expected bytes, then restore the turn; verify the addition disappears and original bytes return. |
| Profile | `storage::tests` | Rename a closed chat, quit fully, restart and export. Verify title, messages and attachments, not just the sidebar entry. |
| Search | `sidebar_search` | Search for unique text in a closed chat. Open the result and verify the match. Check book-body search separately with the option off and on. |

## Multi-step checks

**Late events.** Have the fixture delay the final chunk of A. Stop A, start B in the same chat and release A. B must remain active until its own completion. Repeat with an interrupted tool call: no partial call may execute. Inspect the next request for [paired tool results](HARNESS.md#one-assistant-turn).

**Import and recovery.** Export a synthetic chat, edit the local copy, then import the older bundle. Check that the newer local record wins without silent replacement. Verify the pre-import backup separately. For filesystem failure checks use a throwaway test fixture, not real profile permissions or a full system disk. See [storage test cases](STORAGE.md#change-checklist).

**Desktop lifecycle.** Compare minimum and normal window sizes. Verify keyboard focus, Escape, and any changed overlays. Hide to tray and reopen during a stream. Then use Quit, restart and confirm saved bounds and final chat contents. Closing a tab or hiding the window is not a shutdown test.

## Before reporting success

Run the [integration checks in order](DEVELOPMENT.md#isolated-checks). Never run the entire ignored suite: it includes a billable live provider test. Use the [performance comparison](PERFORMANCE.md) for latency or memory claims.

Record the revision, platform, build mode, filters and matched counts, manual steps, expected versus observed behavior, and skipped checks. Redact logs and fixtures before sharing. A successful process exit doesn't verify rendering or focus. Quit the app before cleaning up the isolated profile.
