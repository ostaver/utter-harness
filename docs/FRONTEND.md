# Frontend

[main.rs](../src/main.rs) starts `gpui_platform::application()` with `UtterAssets`, registers fonts, native app/window menus, macOS lifecycle shortcuts (`Cmd+Q`/`Cmd+H`/`Cmd+M`/`Ctrl+Cmd+F`) and Dock `on_reopen` handling before opening the window. [app.rs](../src/ui/app.rs) owns the `UtterApp` entity, root render, shortcuts and frame loop. Most [UI files](../src/ui/) are sibling `impl UtterApp` blocks, not independent views. Native file/folder pickers use `rfd::AsyncFileDialog` from GPUI's foreground executor so macOS AppKit sheets run on the main thread while file I/O stays off-thread.

`conversations.rs` manages chat selection and tab lifetime; `tabs.rs` draws the strip; `settings.rs` renders the tabbed Settings popover (`Ctrl+,`) and holds its ephemeral tab and reset-confirmation state. `completion.rs` consumes streams, `generation.rs` tracks cancellation per chat, `book_cache.rs` shares indexing jobs and `harness.rs` handles tool rounds and permissions. A background chat can still produce events. Route updates by chat and generation, not current selection.

## Add a control

1. Put it in the owning surface, e.g. [composer.rs](../src/ui/composer.rs). Use [identity tokens](../IDENTITY.md) and follow [Interface copy](#interface-copy) for labels, hints and tooltips.
2. Set a stable `.id(...)` before `.on_click(cx.listener(...))`. Pair `hover_p` during render with `set_hover` on hover changes using the same key, not instant `.hover()`. Unmounted rows never send `on_hover(false)`; `HoverSet` releases keys untouched for more than three ticks.
3. Mutate in the listener and call `cx.notify()`. Inline [TextInput](../src/ui/text_input.rs) and `HoverSet` updates don't dirty the parent automatically. Register each in `UtterApp::new` with `cx.observe` and retain or detach the subscription. Include new inputs in focus tracking for caret redraws.
4. For shortcuts use `normalize_shortcut_key` and exclude Alt from Ctrl chords so AltGr still types (on macOS, allow Option-composed `key_char` input and follow Cmd line/doc navigation plus Option word navigation). Respect `has_blocking_modal()` (including in `can_submit()`) and wire dismissal into `close_top_overlay`. `Ctrl+1`–`Ctrl+9` / `Cmd+1`–`Cmd+9` jumps to open tabs, `Ctrl+Tab` / `Cmd+Shift+[` / `Cmd+Shift+]` cycles tabs, and `Ctrl+F` / `Cmd+F` focuses and selects the query even when Find is already open.

## Interface copy

**Settings → General → Language** saves the interface choice. English is the default; DevTerms shows stable message keys such as `⟦theme.dark⟧`. Formatted messages identify each named placeholder beside its live value. Downloadable language packs are not available yet.

Define shared English copy and its stable key together in [app_text.rs](../src/app_text.rs). Give distinct meanings separate keys even when their English wording matches. Keep whole sentence and plural templates together so a translation can reorder their arguments. Do not derive keys from wording, GPUI element IDs, or command triggers.

Render app notices in the current language. Do not localize chat contents, filenames, model IDs, slash-command syntax, or text sent to the model in DevTerms. Keep a readable English fallback for notices in saved conversations and exports.

## Focus and paint order

Keep `WindowControlArea::Drag` only on the non-interactive brand gutter and trailing spacer siblings in [titlebar.rs](../src/ui/titlebar.rs). GPUI checks parents first; a draggable root steals tabs and native window buttons.
Below `TITLEBAR_HEIGHT`, paint the body and toast, then the titlebar chrome (so the active folder tab's bottom fillets overlap the main stage's top edge cleanly), then the dismissal catcher, Details, Settings, Usage, book index, suggestion, approval, restore and intro. Skip the body while intro is opaque; `.occlude()` blocks clicks during fade-out. Transfer focus to the composer after intro. Focus `root_focus` once per approval call. Background approvals require a click, never typing in another chat.

The catcher receives clicks before underlying toggles. Skip the hovered toggle's own popover or it immediately reopens. Header popovers reverse from the current reveal when retoggled; None unmounts them without an exit. After intro handling, Escape cancels restore, denies an active-chat approval (never a background chat's approval), then dismisses import confirmation, suggestion, Usage, book index, prediction choices, slash menu, model picker, Settings reset confirmation, Settings, Details, find, sidebar search, rename, attachment loading, edit, or stops streaming in the active chat, one at a time. `Enter` confirms a pending restore. Closing Find or sidebar search restores composer focus.

With [next-message predictions](BACKEND.md#next-message-predictions), **Tab** or **Right** inserts only the dim suffix at the end of a matching single-line draft. No selection or command menu can be active. With multiple suggestions, **Tab** on an exact choice opens the alternatives; use the arrow keys and Enter to replace the draft or Escape to dismiss. Insertion never submits.

## Lists, search and rendering

- [Messages](../src/ui/messages.rs) use variable-height `ListState`. Follow the tail unless scrolled away; filtered find uses `Normal` and maps rows to original indexes. Never borrow list state in its row callback. Reapply height estimates after first layout and width changes or the thumb can't reach unseen rows. Use `.on_scroll` with `ScrollEvent`.
- [Thread Find](../src/ui/thread_find.rs) reuses hits for the same query and weak conversation version. Only nonterminal stream batches targeting the known last message may carry the prefix forward. Recheck that row on the next render; invalidate the whole search on structural changes. Show a “No matching messages” empty state when a query has no hits.
- [Sidebar](../src/ui/sidebar.rs) filters snapshots off-thread across titles, messages, thinking, attachment names and tool details. Bump `chats_rev` on mutation (`chat_mut` does this). Keep old hits mapped by chat ID while waiting, reject obsolete jobs and delay same-query refreshes by 200 ms. Enter scans directly if cached query or revision differs. Closing a tab removes it from the strip without cancelling active background runs.
- [Markdown](../src/ui/markdown.rs) caches parsed blocks by message ID with an approximate 32 MiB budget. Appends can reparse from a stable checkpoint; edits must match a full parse. Preserve inline angle-bracket tokens (e.g. `Vec<String>`, `<API_KEY>`), keep formatting/links across soft breaks and render task items without double bullets. Use the message, table-cell and list-item seed helpers, not row numbers or arithmetic offsets.

## Frames and tasks

Answers flow in by paragraph. A blank line releases the preceding text, and long unbroken streams (>360 bytes) flush at newline or space boundaries so answers do not stall behind “Thinking…”; the final paragraph appears when the response finishes. New Markdown blocks glide into place and prose sharpens from a soft blur. Only the display is paced: saving, tools and cancellation use the received response immediately. Switching chats or opening Find shows received text without replay. None shows received text immediately and keeps the waiting state still.

The animated dot matrix and clock stay beside “Thinking…” while the model reasons. A tool turn shows “Working…” above progress updates and actions in order. Click a group to see individual actions, then click an action for its output (collapsed above 4,000 characters with a Show all / Show less toggle), copy control or diff. Restore remains available on eligible writes. After completion, click “Worked for…” to reopen the timeline without hiding the answer. Model reasoning is separate from progress updates and available on demand when the provider supplied it. Older conversations without a duration omit the time. Find shows individual matching messages rather than folding them into a timeline.

In the chat header, hovering Settings morphs the gear into sliders, which stay visible while Settings is open. Export uses the same arrow drop as `/export` but stays still when the chat is empty.

Sidebar search, clear, collapse, new chat and conversation icons respond to hover. The expand and new chat controls retain their motion in the collapsed header. The sun and moon morph with the theme crossfade.

Sidebar, header and tab actions show delayed tooltips, including the destination of the theme switch. Use `ControlHint` for icon buttons so the same localized label is available to assistive technology. The chat underline follows the selected tab across the strip. Settings sections and segmented choices slide one highlight between fixed buttons, retargeting from its current position on rapid clicks. The chosen setting takes effect immediately.

Hover the context meter below the composer for the model’s window, used and remaining tokens, and the same session breakdown as Session Details. The window and remaining count are unavailable when the provider supplies no limit.

Chat input icons morph on hover. The slash, Deep Think and lightning controls keep their active shapes while selected. Send stays still when disabled. Press feedback moves the icon without shifting the button or its label horizontally.

Use the [shared motion policy](../src/ui/animations.rs) for durations, travel, stagger and frame demand. Full runs on display ticks; Balanced uses shorter transitions and paces decoration-only work at about 30 Hz. The sidebar helix (isolated in a `DnaHelixView` child entity so idle ticks do not rebuild `UtterApp`), thinking indicator and Full mode’s enabled Send orbit keep moving without pointer input. Visible windows continue at about 30 Hz when unfocused. Hidden or minimized windows pause animation until restored. None resolves to the actual target on the first paint, clears visual-only work and never requests an animation frame. Keep data, input and post-layout corrections independent of animation.

The composer’s command palette floats above the input and scrolls the keyboard selection into view. In Full, the palette glides open and closed with `ease_glide` and cascades rows toward its header. Opening the full list scrambles only the command names, bringing each letter into focus in turn. Each command icon morphs once with its row and responds to hover. Filtering restores readable names immediately. Balanced keeps the hover morph but skips the opening flourish and scramble; None switches states instantly. Search matching updates immediately on every keystroke; filtered-out rows ease out of layout without delaying input. Only active matching rows handle clicks, hover selection or keyboard actions, and toolbar feedback changes presentation without delaying the toggle or moving its hitbox.

The folder tab strip lives inside the 38 px titlebar row beside the "Utter Harness" brand pill (aligned to the main stage's left edge while the sidebar is open; on macOS, the brand pill clears the positioned native traffic lights when windowed, collapses in fullscreen, and omits the right-side Windows caption buttons), painted after the main stage so the active tab's fill joins seamlessly over the stage's top edge with vector concave outer fillets (hiding the left fillet and flattening the stage's top-left corner when the first tab is active and flush with the stage). Entering/closing tab widths and active/inactive fusion glide with `ease_glide`; closing tabs render as paint-only ghosts and `None` settles immediately. The main stage sits directly below `TITLEBAR_HEIGHT` regardless of open tab count.

The housekeeping timer handles focused caret updates, pending saves and real deadlines. [Toast lifetime](../src/ui/toast_clock.rs) uses monotonic time, not frame steps. Hover pauses the deadline; deactivation resumes it. Stream events notify independently and elapsed time is still readable in None. Do not use an entrance or exit timeout to decide when work can start.

`cx.spawn` runs on the foreground executor. Keep HTTP and blocking work on `UtterApp.rt`; drain bounded channels on the UI side. Store or detach tasks. Across awaits keep weak handles, tolerate closed views and use the inner `cx` in updates. Never read or update the same entity from inside its update.

## Paint pitfalls

- `canvas` is a leaf: layer it absolutely in a relative `div`. For drags register window capture during paint; end on loss of the pressed left button even outside bounds.
- For an accent bar on a card, inset an absolute rounded bar inside a clipped relative card; escape tooltip clipping with `deferred(...).with_priority(1)`.
- Scale fixed-size SVGs via transforms (`Icon::render_scaled`) to avoid atlas churn. Blink carets by overlay or alpha, never by changing layout text.
