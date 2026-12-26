use super::predictive_typing_suggestions::PaintMarker;
use crate::assets::FONT_SANS;
use crate::theme::{UtterTheme, radius, typography};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::{Deref, DerefMut, Range};
use std::path::PathBuf;
use std::rc::Rc;

const MASK_BULLET: &str = "•";
const MAX_UNDO_HISTORY: usize = 150;

/// Normalizes a keyboard event `key` to an ASCII lowercase shortcut letter when
/// the user's active OS layout emits non-Latin characters (e.g., Macedonian/Russian Cyrillic).
pub fn normalize_shortcut_key(key: &str) -> std::borrow::Cow<'_, str> {
    if key.is_ascii() {
        if key.bytes().any(|b| b.is_ascii_uppercase()) {
            return std::borrow::Cow::Owned(key.to_ascii_lowercase());
        }
        return std::borrow::Cow::Borrowed(key);
    }

    #[cfg(target_os = "windows")]
    {
        let mut chars = key.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && let Ok(code) = u16::try_from(ch as u32)
        {
            #[link(name = "user32")]
            unsafe extern "system" {
                fn GetKeyboardLayout(id_thread: u32) -> isize;
                fn VkKeyScanExW(ch: u16, dwhkl: isize) -> i16;
            }
            let packed = unsafe {
                let hkl = GetKeyboardLayout(0);
                VkKeyScanExW(code, hkl)
            };
            if packed != -1 {
                let vk = (packed & 0xff) as u8;
                if vk.is_ascii_uppercase() {
                    return std::borrow::Cow::Owned((vk as char).to_ascii_lowercase().to_string());
                }
            }
        }
    }

    std::borrow::Cow::Borrowed(key)
}

#[derive(Clone, Debug)]
pub enum TextInputEvent {
    Change(String),
    Submit(String),
    Escape,
    ArrowUp,
    ArrowDown,
    Tab,
    PastePaths(Vec<PathBuf>),
    PasteImage { bytes: Vec<u8>, ext: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BufferSnapshot {
    value: String,
    cursor: usize,
    selection_anchor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    InsertWord,
    InsertSpace,
    DeleteBack,
    DeleteForward,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DragMode {
    Char,
    Word(Range<usize>),
    Line(Range<usize>),
}

/// Pure, UI-independent text buffer with full cursor and anchor-based selection semantics.
#[derive(Clone, Debug)]
pub struct TextBuffer {
    pub value: String,
    pub multiline: bool,
    pub masked: bool,
    pub max_len: Option<usize>,
    pub cursor: usize,
    pub selection_anchor: usize,
    undo_stack: Vec<BufferSnapshot>,
    redo_stack: Vec<BufferSnapshot>,
    last_edit_kind: Option<EditKind>,
}

impl TextBuffer {
    pub fn new(multiline: bool) -> Self {
        Self {
            value: String::new(),
            multiline,
            masked: false,
            max_len: None,
            cursor: 0,
            selection_anchor: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit_kind: None,
        }
    }

    fn snapshot(&self) -> BufferSnapshot {
        BufferSnapshot {
            value: self.value.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        }
    }

    fn record_undo(&mut self, kind: EditKind) {
        self.redo_stack.clear();
        let coalesce = matches!(
            (self.last_edit_kind, kind),
            (Some(EditKind::InsertWord), EditKind::InsertWord)
                | (Some(EditKind::InsertWord), EditKind::InsertSpace)
                | (Some(EditKind::DeleteBack), EditKind::DeleteBack)
                | (Some(EditKind::DeleteForward), EditKind::DeleteForward)
        );
        if !coalesce || self.undo_stack.is_empty() {
            let snap = self.snapshot();
            if self.undo_stack.last() != Some(&snap) {
                self.undo_stack.push(snap);
                if self.undo_stack.len() > MAX_UNDO_HISTORY {
                    self.undo_stack.remove(0);
                }
            }
        }
        self.last_edit_kind = Some(kind);
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let cur = self.snapshot();
        self.redo_stack.push(cur);
        if self.redo_stack.len() > MAX_UNDO_HISTORY {
            self.redo_stack.remove(0);
        }
        self.value = prev.value;
        self.cursor = self.clamp_char_boundary(prev.cursor);
        self.selection_anchor = self.clamp_char_boundary(prev.selection_anchor);
        self.last_edit_kind = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = self.snapshot();
        self.undo_stack.push(cur);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.value = next.value;
        self.cursor = self.clamp_char_boundary(next.cursor);
        self.selection_anchor = self.clamp_char_boundary(next.selection_anchor);
        self.last_edit_kind = None;
        true
    }

    pub fn set_value(&mut self, value: impl Into<String>) {
        let mut s = value.into();
        if !self.multiline {
            s = s.replace(['\r', '\n'], " ");
        }
        if let Some(max) = self.max_len
            && s.chars().count() > max
        {
            s = s.chars().take(max).collect();
        }
        self.value = s;
        let end = self.value.len();
        self.cursor = end;
        self.selection_anchor = end;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit_kind = None;
    }

    // One undo step for a completion, independent of typing on either side.
    fn complete(&mut self, choice: &str) {
        let mut next = if self.multiline {
            choice.to_string()
        } else {
            choice.replace(['\r', '\n'], " ")
        };
        if let Some(max) = self.max_len
            && next.chars().count() > max
        {
            next = next.chars().take(max).collect();
        }
        if self.value != next {
            self.record_undo(EditKind::Other);
            if let Some(suffix) = next.strip_prefix(&self.value) {
                self.value.push_str(suffix);
            } else {
                self.value = next;
            }
            self.set_cursor(self.value.len(), false);
        }
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
        self.selection_anchor = 0;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit_kind = None;
    }

    pub fn clamp_char_boundary(&self, pos: usize) -> usize {
        let mut p = pos.min(self.value.len());
        while p > 0 && !self.value.is_char_boundary(p) {
            p -= 1;
        }
        p
    }

    pub fn selection_range(&self) -> Range<usize> {
        let a = self.clamp_char_boundary(self.selection_anchor);
        let b = self.clamp_char_boundary(self.cursor);
        if a <= b { a..b } else { b..a }
    }

    pub fn has_selection(&self) -> bool {
        !self.selection_range().is_empty()
    }

    pub fn selected_text(&self) -> &str {
        let range = self.selection_range();
        &self.value[range]
    }

    pub fn set_cursor(&mut self, pos: usize, keep_selection: bool) {
        let clamped = self.clamp_char_boundary(pos);
        self.cursor = clamped;
        if !keep_selection {
            self.selection_anchor = clamped;
        }
        self.last_edit_kind = None;
    }

    pub fn collapse_selection(&mut self) {
        let clamped = self.clamp_char_boundary(self.cursor);
        self.cursor = clamped;
        self.selection_anchor = clamped;
        self.last_edit_kind = None;
    }

    pub fn select_all(&mut self) {
        if self.value.is_empty() {
            self.cursor = 0;
            self.selection_anchor = 0;
        } else {
            self.selection_anchor = 0;
            self.cursor = self.value.len();
        }
        self.last_edit_kind = None;
    }

    pub fn delete_selection(&mut self) -> bool {
        let range = self.selection_range();
        if range.is_empty() {
            return false;
        }
        self.value.drain(range.clone());
        self.cursor = range.start;
        self.selection_anchor = range.start;
        true
    }

    /// Inserts text at the cursor, replacing any active selection and honoring `max_len`.
    /// Returns `true` if `self.value` changed.
    pub fn insert_str(&mut self, text: &str) -> bool {
        let filtered: String = if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace("\r\n", " ").replace(['\r', '\n'], " ")
        };
        if filtered.is_empty() {
            return false;
        }

        // Check capacity BEFORE recording undo so typing at max_len never wipes
        // `redo_stack` or pushes a no-op snapshot.
        let sel_range = self.selection_range();
        let has_sel = !sel_range.is_empty();
        let to_insert: String = if let Some(max) = self.max_len {
            let sel_chars = self.value[sel_range].chars().count();
            let remaining_chars = self.value.chars().count().saturating_sub(sel_chars);
            let room = max.saturating_sub(remaining_chars);
            if room == 0 && !has_sel {
                return false;
            }
            filtered.chars().take(room).collect()
        } else {
            filtered
        };

        let edit_kind = if !has_sel && to_insert.chars().count() == 1 {
            if to_insert == " " {
                EditKind::InsertSpace
            } else if !to_insert.chars().next().is_some_and(char::is_whitespace) {
                EditKind::InsertWord
            } else {
                EditKind::Other
            }
        } else {
            EditKind::Other
        };
        self.record_undo(edit_kind);

        let had_selection = self.delete_selection();
        if to_insert.is_empty() {
            return had_selection;
        }

        let idx = self.clamp_char_boundary(self.cursor);
        self.value.insert_str(idx, &to_insert);
        let new_pos = idx + to_insert.len();
        self.cursor = new_pos;
        self.selection_anchor = new_pos;
        true
    }

    pub fn copy_selection(&self) -> Option<String> {
        if self.masked || !self.has_selection() {
            return None;
        }
        Some(self.selected_text().to_string())
    }

    pub fn cut_selection(&mut self) -> Option<String> {
        if self.masked || !self.has_selection() {
            return None;
        }
        self.record_undo(EditKind::Other);
        let text = self.selected_text().to_string();
        self.delete_selection();
        Some(text)
    }

    pub fn backspace(&mut self) -> bool {
        if self.has_selection() {
            self.record_undo(EditKind::Other);
            return self.delete_selection();
        }
        let end = self.clamp_char_boundary(self.cursor);
        if end == 0 {
            return false;
        }
        self.record_undo(EditKind::DeleteBack);
        let start = self.prev_char_boundary(end);
        self.value.drain(start..end);
        self.cursor = start;
        self.selection_anchor = start;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        if self.has_selection() {
            self.record_undo(EditKind::Other);
            return self.delete_selection();
        }
        let start = self.clamp_char_boundary(self.cursor);
        if start >= self.value.len() {
            return false;
        }
        self.record_undo(EditKind::DeleteForward);
        let end = self.next_char_boundary(start);
        self.value.drain(start..end);
        self.cursor = start;
        self.selection_anchor = start;
        true
    }

    pub fn delete_word_backward(&mut self) -> bool {
        if self.has_selection() {
            self.record_undo(EditKind::Other);
            return self.delete_selection();
        }
        let end = self.clamp_char_boundary(self.cursor);
        if end == 0 {
            return false;
        }
        self.record_undo(EditKind::Other);
        let start = self.prev_word_boundary(end);
        self.value.drain(start..end);
        self.cursor = start;
        self.selection_anchor = start;
        true
    }

    pub fn delete_word_forward(&mut self) -> bool {
        if self.has_selection() {
            self.record_undo(EditKind::Other);
            return self.delete_selection();
        }
        let start = self.clamp_char_boundary(self.cursor);
        if start >= self.value.len() {
            return false;
        }
        self.record_undo(EditKind::Other);
        let end = self.next_word_boundary(start);
        self.value.drain(start..end);
        self.cursor = start;
        self.selection_anchor = start;
        true
    }

    pub fn delete_to_line_start(&mut self) -> bool {
        if self.has_selection() {
            self.record_undo(EditKind::Other);
            return self.delete_selection();
        }
        let end = self.clamp_char_boundary(self.cursor);
        let start = if self.multiline {
            self.line_start(end)
        } else {
            0
        };
        if start == end {
            return false;
        }
        self.record_undo(EditKind::Other);
        self.value.drain(start..end);
        self.cursor = start;
        self.selection_anchor = start;
        true
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            let start = self.selection_range().start;
            self.set_cursor(start, false);
        } else {
            let target = self.prev_char_boundary(self.cursor);
            self.set_cursor(target, extend);
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            let end = self.selection_range().end;
            self.set_cursor(end, false);
        } else {
            let target = self.next_char_boundary(self.cursor);
            self.set_cursor(target, extend);
        }
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let target = self.prev_word_boundary(self.cursor);
        self.set_cursor(target, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let target = self.next_word_boundary(self.cursor);
        self.set_cursor(target, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        let target = if self.multiline {
            self.line_start(self.cursor)
        } else {
            0
        };
        self.set_cursor(target, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let target = if self.multiline {
            self.line_end(self.cursor)
        } else {
            self.value.len()
        };
        self.set_cursor(target, extend);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.set_cursor(0, extend);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.set_cursor(self.value.len(), extend);
    }

    pub fn prev_char_boundary(&self, pos: usize) -> usize {
        let p = self.clamp_char_boundary(pos);
        if p == 0 {
            return 0;
        }
        let mut prev = p - 1;
        while prev > 0 && !self.value.is_char_boundary(prev) {
            prev -= 1;
        }
        prev
    }

    pub fn next_char_boundary(&self, pos: usize) -> usize {
        let p = self.clamp_char_boundary(pos);
        if p >= self.value.len() {
            return self.value.len();
        }
        let mut next = p + 1;
        while next < self.value.len() && !self.value.is_char_boundary(next) {
            next += 1;
        }
        next
    }

    pub fn prev_word_boundary(&self, pos: usize) -> usize {
        let mut p = self.clamp_char_boundary(pos);
        while p > 0 {
            let prev = self.prev_char_boundary(p);
            if self.value[prev..p].chars().all(char::is_whitespace) {
                p = prev;
            } else {
                break;
            }
        }
        let Some(target_kind) = self.value[..p].chars().next_back().map(char_class) else {
            return 0;
        };
        while p > 0 {
            let prev = self.prev_char_boundary(p);
            if self.value[prev..p]
                .chars()
                .next()
                .is_some_and(|c| char_class(c) == target_kind)
            {
                p = prev;
            } else {
                break;
            }
        }
        p
    }

    pub fn next_word_boundary(&self, pos: usize) -> usize {
        let mut p = self.clamp_char_boundary(pos);
        let len = self.value.len();
        let Some(target_kind) = self.value[p..].chars().next().map(char_class) else {
            return len;
        };
        while p < len {
            let next = self.next_char_boundary(p);
            if self.value[p..next]
                .chars()
                .next()
                .is_some_and(|c| char_class(c) == target_kind)
            {
                p = next;
            } else {
                break;
            }
        }
        if target_kind != CharClass::Whitespace {
            while p < len {
                let next = self.next_char_boundary(p);
                if self.value[p..next].chars().all(char::is_whitespace) {
                    p = next;
                } else {
                    break;
                }
            }
        }
        p
    }

    pub fn line_start(&self, pos: usize) -> usize {
        let p = self.clamp_char_boundary(pos);
        self.value[..p].rfind('\n').map(|i| i + 1).unwrap_or(0)
    }

    pub fn line_end(&self, pos: usize) -> usize {
        let p = self.clamp_char_boundary(pos);
        self.value[p..]
            .find('\n')
            .map(|i| p + i)
            .unwrap_or(self.value.len())
    }

    pub fn line_range_at(&self, pos: usize) -> Range<usize> {
        let start = self.line_start(pos);
        let end = self.line_end(pos);
        start..end
    }

    pub fn word_range_at(&self, pos: usize) -> Range<usize> {
        if self.value.is_empty() {
            return 0..0;
        }
        let mut p = self.clamp_char_boundary(pos);
        if p == self.value.len() {
            p = self.prev_char_boundary(p);
        }
        let Some(ch) = self.value[p..].chars().next() else {
            return p..p;
        };
        let kind = char_class(ch);
        let mut start = p;
        while start > 0 {
            let prev = self.prev_char_boundary(start);
            if self.value[prev..start]
                .chars()
                .next()
                .is_some_and(|c| char_class(c) == kind)
            {
                start = prev;
            } else {
                break;
            }
        }
        let mut end = self.next_char_boundary(p);
        while end < self.value.len() {
            let next = self.next_char_boundary(end);
            if self.value[end..next]
                .chars()
                .next()
                .is_some_and(|c| char_class(c) == kind)
            {
                end = next;
            } else {
                break;
            }
        }
        start..end
    }

    /// Moves vertically across logical `\n` lines. Returns `true` if the cursor moved to another line.
    pub fn move_vertical_logical(&mut self, up: bool, extend: bool) -> bool {
        if !self.multiline || !self.value.contains('\n') {
            return false;
        }
        let pos = self.clamp_char_boundary(self.cursor);
        let line_start = self.line_start(pos);
        let col_chars = self.value[line_start..pos].chars().count();

        if up {
            if line_start == 0 {
                return false;
            }
            let prev_line_end = line_start - 1;
            let prev_line_start = self.line_start(prev_line_end);
            let target_offset = self.value[prev_line_start..prev_line_end]
                .char_indices()
                .nth(col_chars)
                .map(|(idx, _)| prev_line_start + idx)
                .unwrap_or(prev_line_end);
            self.set_cursor(target_offset, extend);
            true
        } else {
            let Some(rel_nl) = self.value[pos..].find('\n') else {
                return false;
            };
            let next_line_start = pos + rel_nl + 1;
            let next_line_end = self.line_end(next_line_start);
            let target_offset = self.value[next_line_start..next_line_end]
                .char_indices()
                .nth(col_chars)
                .map(|(idx, _)| next_line_start + idx)
                .unwrap_or(next_line_end);
            self.set_cursor(target_offset, extend);
            true
        }
    }

    pub fn display_text(&self) -> String {
        if self.masked {
            MASK_BULLET.repeat(self.value.chars().count())
        } else {
            self.value.clone()
        }
    }

    pub fn value_byte_to_display_byte(&self, value_byte: usize) -> usize {
        let clamped = self.clamp_char_boundary(value_byte);
        if !self.masked {
            return clamped;
        }
        self.value[..clamped].chars().count() * MASK_BULLET.len()
    }

    pub fn display_byte_to_value_byte(&self, display_byte: usize) -> usize {
        if !self.masked {
            return self.clamp_char_boundary(display_byte);
        }
        let bullet_len = MASK_BULLET.len();
        let char_idx = display_byte / bullet_len;
        self.value
            .char_indices()
            .nth(char_idx)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(self.value.len())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Whitespace,
    Punctuation,
}

fn char_class(c: char) -> CharClass {
    if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Whitespace
    } else {
        CharClass::Punctuation
    }
}

pub(super) struct InlineHint<'a> {
    pub suffix: Cow<'a, str>,
    pub marker: Option<PaintMarker>,
}

pub struct TextInput {
    pub buffer: TextBuffer,
    pub placeholder: String,
    pub submit_on_enter: bool,
    pub focus_handle: FocusHandle,
    pub scroll_handle: ScrollHandle,
    accept_media_paste: bool,
    dragging: bool,
    drag_mode: DragMode,
    last_layout: Rc<RefCell<Option<TextLayout>>>,
    preferred_x: Option<Pixels>,
}

impl Deref for TextInput {
    type Target = TextBuffer;

    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}

impl DerefMut for TextInput {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buffer
    }
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    pub fn new(placeholder: impl Into<String>, multiline: bool, cx: &mut Context<Self>) -> Self {
        Self {
            buffer: TextBuffer::new(multiline),
            placeholder: placeholder.into(),
            submit_on_enter: true,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            accept_media_paste: false,
            dragging: false,
            drag_mode: DragMode::Char,
            last_layout: Rc::new(RefCell::new(None)),
            preferred_x: None,
        }
    }

    pub fn with_media_paste(mut self, enabled: bool) -> Self {
        self.accept_media_paste = enabled;
        self
    }

    pub fn with_submit_on_enter(mut self, submit_on_enter: bool) -> Self {
        self.submit_on_enter = submit_on_enter;
        self
    }

    /// Runtime toggle for the "Send on Enter" setting.
    pub fn set_submit_on_enter(&mut self, submit_on_enter: bool) {
        self.submit_on_enter = submit_on_enter;
    }

    pub fn with_masked(mut self, masked: bool) -> Self {
        self.buffer.masked = masked;
        self
    }

    pub fn with_max_len(mut self, max_len: usize) -> Self {
        self.buffer.max_len = Some(max_len);
        self
    }

    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.buffer.set_value(value);
        self
    }

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.buffer.set_value(value);
        self.preferred_x = None;
        self.dragging = false;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.buffer.clear();
        self.preferred_x = None;
        self.dragging = false;
        *self.last_layout.borrow_mut() = None;
        cx.emit(TextInputEvent::Change(String::new()));
        cx.notify();
    }

    pub(super) fn complete(&mut self, choice: &str, cx: &mut Context<Self>) {
        self.buffer.complete(choice);
        self.preferred_x = None;
        self.dragging = false;
        cx.notify();
    }

    fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.buffer.insert_str(text) {
            cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
            cx.notify();
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.buffer.value.is_empty() {
            return 0;
        }
        let guard = self.last_layout.borrow();
        let Some(layout) = guard.as_ref() else {
            return self.buffer.value.len();
        };
        let display_idx = closest_index_in_layout(layout, position);
        self.buffer.display_byte_to_value_byte(display_idx)
    }

    fn move_cursor_vertical(&mut self, up: bool, extend: bool) -> bool {
        if !self.buffer.multiline {
            return false;
        }
        // Prefer visual (soft-wrapped) navigation when layout is available
        let visual_target = {
            let guard = self.last_layout.borrow();
            guard.as_ref().and_then(|layout| {
                let disp_idx = self.buffer.value_byte_to_display_byte(self.buffer.cursor);
                let pos = layout.position_for_index(disp_idx)?;
                let bounds = layout.bounds();
                let lh = layout.line_height();
                if lh <= Pixels::ZERO {
                    return None;
                }
                let target_x = self.preferred_x.unwrap_or(pos.x);
                let target_y = if up {
                    if pos.y <= bounds.top() + px(1.0) {
                        return Some((None, target_x));
                    }
                    pos.y - lh * 0.5
                } else {
                    if pos.y + lh >= bounds.bottom() - px(1.0) {
                        return Some((None, target_x));
                    }
                    pos.y + lh * 1.5
                };
                let disp_target = closest_index_in_layout(layout, point(target_x, target_y));
                let val_target = self.buffer.display_byte_to_value_byte(disp_target);
                Some((Some(val_target), target_x))
            })
        };

        if let Some((maybe_target, pref_x)) = visual_target {
            if let Some(target) = maybe_target {
                if target != self.buffer.cursor {
                    self.preferred_x = Some(pref_x);
                    self.buffer.set_cursor(target, extend);
                    return true;
                }
                // Soft-wrap boundary stuck on same byte index: fall back to logical line move.
                return self.buffer.move_vertical_logical(up, extend);
            }
            return false;
        }

        // Fallback to logical `\n` line movement before first paint
        self.buffer.move_vertical_logical(up, extend)
    }

    fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.focus_handle.focus(window, cx);
        self.preferred_x = None;

        if self.buffer.value.is_empty() {
            self.buffer.cursor = 0;
            self.buffer.selection_anchor = 0;
            self.dragging = false;
            cx.notify();
            return;
        }

        let idx = self.index_for_mouse_position(ev.position);
        match ev.click_count {
            0 | 1 => {
                if ev.modifiers.shift {
                    self.buffer.set_cursor(idx, true);
                } else {
                    self.buffer.set_cursor(idx, false);
                }
                self.drag_mode = DragMode::Char;
            }
            2 => {
                let word = self.buffer.word_range_at(idx);
                self.buffer.selection_anchor = word.start;
                self.buffer.cursor = word.end;
                self.drag_mode = DragMode::Word(word);
            }
            _ => {
                let line = self.buffer.line_range_at(idx);
                self.buffer.selection_anchor = line.start;
                self.buffer.cursor = line.end;
                self.drag_mode = DragMode::Line(line);
            }
        }
        self.dragging = true;
        cx.notify();
    }

    fn handle_mouse_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.dragging || self.buffer.value.is_empty() {
            return;
        }
        let idx = self.index_for_mouse_position(position);
        let (new_anchor, new_cursor) = match &self.drag_mode {
            DragMode::Char => (self.buffer.selection_anchor, idx),
            DragMode::Word(base) => {
                let target = self.buffer.word_range_at(idx);
                if target.start < base.start {
                    (base.end, target.start)
                } else if target.end > base.end {
                    (base.start, target.end)
                } else {
                    (base.start, base.end)
                }
            }
            DragMode::Line(base) => {
                let target = self.buffer.line_range_at(idx);
                if target.start < base.start {
                    (base.end, target.start)
                } else if target.end > base.end {
                    (base.start, target.end)
                } else {
                    (base.start, base.end)
                }
            }
        };

        if self.buffer.selection_anchor != new_anchor || self.buffer.cursor != new_cursor {
            self.buffer.selection_anchor = new_anchor;
            self.buffer.cursor = new_cursor;
            cx.notify();
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        // On Windows, AltGr sets both `control` and `alt`. Require `!alt` so
        // European/Macedonian AltGr characters (`@`, `€`, `{`, `}`, `\`, `|`) are not swallowed.
        // On macOS, `platform` (Cmd) is the primary shortcut modifier, `alt` (Option) handles
        // word navigation/deletion and composed characters, and `control` supports Cocoa line keys.
        let primary_mod = if cfg!(target_os = "macos") {
            ks.modifiers.platform && !ks.modifiers.control
        } else {
            ks.modifiers.control
        };
        let ctrl = primary_mod && !ks.modifiers.alt;
        let shift = ks.modifiers.shift;
        let norm_key = normalize_shortcut_key(&ks.key);

        // Let Alt+Up / Alt+Down bubble to UtterApp for prompt-to-prompt jumping.
        if ks.modifiers.alt
            && !ks.modifiers.control
            && !ks.modifiers.platform
            && !shift
            && matches!(ks.key.as_str(), "up" | "down")
        {
            return;
        }

        if cfg!(target_os = "macos")
            && ks.modifiers.alt
            && !ks.modifiers.platform
            && !ks.modifiers.control
        {
            match ks.key.as_str() {
                "left" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_word_left(shift);
                    cx.notify();
                    return;
                }
                "right" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_word_right(shift);
                    cx.notify();
                    return;
                }
                "backspace" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    if self.buffer.delete_word_backward() {
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                "delete" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    if self.buffer.delete_word_forward() {
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                _ => {}
            }
        }

        if cfg!(target_os = "macos")
            && ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.alt
        {
            match norm_key.as_ref() {
                "a" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_home(shift);
                    cx.notify();
                    return;
                }
                "e" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_end(shift);
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Windows CUA clipboard chords (Shift+Insert = paste, Ctrl+Insert = copy, Shift+Delete = cut).
        if shift && !ctrl && !ks.modifiers.alt && ks.key.as_str() == "insert" {
            cx.stop_propagation();
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
                && !text.is_empty()
            {
                self.insert_text(&text, cx);
            }
            return;
        }
        if shift
            && !ctrl
            && !ks.modifiers.alt
            && ks.key.as_str() == "delete"
            && self.buffer.has_selection()
        {
            cx.stop_propagation();
            if let Some(text) = self.buffer.cut_selection() {
                self.preferred_x = None;
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                cx.notify();
            }
            return;
        }

        if ctrl {
            match norm_key.as_ref() {
                "insert" => {
                    cx.stop_propagation();
                    if let Some(text) = self.buffer.copy_selection() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    return;
                }
                "enter" => {
                    cx.stop_propagation();
                    cx.emit(TextInputEvent::Submit(self.buffer.value.clone()));
                    return;
                }
                "a" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.select_all();
                    cx.notify();
                    return;
                }
                "c" => {
                    cx.stop_propagation();
                    if let Some(text) = self.buffer.copy_selection() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    return;
                }
                "x" => {
                    cx.stop_propagation();
                    if let Some(text) = self.buffer.cut_selection() {
                        self.preferred_x = None;
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                "z" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    let changed = if shift {
                        self.buffer.redo()
                    } else {
                        self.buffer.undo()
                    };
                    if changed {
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                "y" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    if self.buffer.redo() {
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                "v" => {
                    cx.stop_propagation();
                    if let Some(item) = cx.read_from_clipboard() {
                        let mut handled_media = false;
                        if self.accept_media_paste {
                            for entry in item.entries() {
                                match entry {
                                    ClipboardEntry::ExternalPaths(paths) => {
                                        let list = paths.paths().to_vec();
                                        if !list.is_empty() {
                                            cx.emit(TextInputEvent::PastePaths(list));
                                            handled_media = true;
                                            break;
                                        }
                                    }
                                    ClipboardEntry::Image(img) => {
                                        let ext = match img.format() {
                                            ImageFormat::Png => "png",
                                            ImageFormat::Jpeg => "jpg",
                                            ImageFormat::Webp => "webp",
                                            ImageFormat::Gif => "gif",
                                            ImageFormat::Bmp => "bmp",
                                            ImageFormat::Tiff => "tiff",
                                            _ => "png",
                                        };
                                        cx.emit(TextInputEvent::PasteImage {
                                            bytes: img.bytes().to_vec(),
                                            ext: ext.to_string(),
                                        });
                                        handled_media = true;
                                        break;
                                    }
                                    ClipboardEntry::String(_) => {}
                                }
                            }
                        }
                        if !handled_media
                            && let Some(text) = item.text()
                            && !text.is_empty()
                        {
                            self.insert_text(&text, cx);
                        }
                    }
                    return;
                }
                "backspace" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    let changed = if cfg!(target_os = "macos") {
                        self.buffer.delete_to_line_start()
                    } else {
                        self.buffer.delete_word_backward()
                    };
                    if changed {
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                "delete" if !cfg!(target_os = "macos") => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    if self.buffer.delete_word_forward() {
                        cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                "left" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    if cfg!(target_os = "macos") {
                        self.buffer.move_home(shift);
                    } else {
                        self.buffer.move_word_left(shift);
                    }
                    cx.notify();
                    return;
                }
                "right" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    if cfg!(target_os = "macos") {
                        self.buffer.move_end(shift);
                    } else {
                        self.buffer.move_word_right(shift);
                    }
                    cx.notify();
                    return;
                }
                "up" if cfg!(target_os = "macos") => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_doc_start(shift);
                    cx.notify();
                    return;
                }
                "down" if cfg!(target_os = "macos") => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_doc_end(shift);
                    cx.notify();
                    return;
                }
                "home" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_doc_start(shift);
                    cx.notify();
                    return;
                }
                "end" => {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_doc_end(shift);
                    cx.notify();
                    return;
                }
                // Let Ctrl+K / Cmd+K bubble up to UtterApp::handle_global_key ("New chat")
                _ => return,
            }
        }

        match ks.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.preferred_x = None;
                self.buffer.collapse_selection();
                cx.emit(TextInputEvent::Escape);
                cx.notify();
            }
            "tab" => {
                cx.emit(TextInputEvent::Tab);
            }
            "up" => {
                if self.move_cursor_vertical(true, shift) {
                    cx.stop_propagation();
                    cx.notify();
                } else if shift {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_doc_start(true);
                    cx.notify();
                } else if self.buffer.has_selection() {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    let start = self.buffer.selection_range().start;
                    self.buffer.set_cursor(start, false);
                    cx.notify();
                } else {
                    self.preferred_x = None;
                    cx.emit(TextInputEvent::ArrowUp);
                }
            }
            "down" => {
                if self.move_cursor_vertical(false, shift) {
                    cx.stop_propagation();
                    cx.notify();
                } else if shift {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    self.buffer.move_doc_end(true);
                    cx.notify();
                } else if self.buffer.has_selection() {
                    cx.stop_propagation();
                    self.preferred_x = None;
                    let end = self.buffer.selection_range().end;
                    self.buffer.set_cursor(end, false);
                    cx.notify();
                } else {
                    self.preferred_x = None;
                    cx.emit(TextInputEvent::ArrowDown);
                }
            }
            "enter" => {
                cx.stop_propagation();
                self.preferred_x = None;
                if self.buffer.multiline && (!self.submit_on_enter || shift) {
                    self.insert_text("\n", cx);
                } else {
                    cx.emit(TextInputEvent::Submit(self.buffer.value.clone()));
                }
            }
            "backspace" => {
                cx.stop_propagation();
                self.preferred_x = None;
                if self.buffer.backspace() {
                    cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                    cx.notify();
                }
            }
            "delete" => {
                cx.stop_propagation();
                self.preferred_x = None;
                if self.buffer.delete_forward() {
                    cx.emit(TextInputEvent::Change(self.buffer.value.clone()));
                    cx.notify();
                }
            }
            "left" => {
                cx.stop_propagation();
                self.preferred_x = None;
                self.buffer.move_left(shift);
                cx.notify();
            }
            "right" => {
                cx.stop_propagation();
                self.preferred_x = None;
                self.buffer.move_right(shift);
                cx.notify();
            }
            "home" => {
                cx.stop_propagation();
                self.preferred_x = None;
                self.buffer.move_home(shift);
                cx.notify();
            }
            "end" => {
                cx.stop_propagation();
                self.preferred_x = None;
                self.buffer.move_end(shift);
                cx.notify();
            }
            "space" => {
                cx.stop_propagation();
                self.insert_text(" ", cx);
            }
            _ => {
                // On Windows/Linux, plain Alt+key is a menu chord (AltGr sets both
                // control+alt). On macOS, Option+key produces composed symbols (`#`,
                // `@`, `€`, `{`, `}`, `\`, `|`) via `key_char`.
                let allow_key_char = if cfg!(target_os = "macos") {
                    !ks.modifiers.control && !ks.modifiers.platform
                } else {
                    !(ks.modifiers.alt && !ks.modifiers.control)
                };
                if allow_key_char && let Some(kc) = &ks.key_char {
                    if !kc.chars().all(|c| c.is_control()) {
                        cx.stop_propagation();
                        self.insert_text(kc, cx);
                    }
                } else if ks.key.chars().count() == 1
                    && !ks.modifiers.alt
                    && !ks.modifiers.control
                    && !ks.modifiers.platform
                {
                    cx.stop_propagation();
                    let ch = ks.key.clone();
                    if shift {
                        self.insert_text(&ch.to_uppercase(), cx);
                    } else {
                        self.insert_text(&ch, cx);
                    }
                }
            }
        }
    }

    pub fn render_styled(
        &self,
        theme: UtterTheme,
        window: &Window,
        cx: &mut Context<Self>,
        min_height: Pixels,
        font_size: Pixels,
        caret_on: bool,
    ) -> impl IntoElement {
        self.render_input(theme, window, cx, (min_height, font_size), caret_on, None)
    }

    pub(super) fn render_input(
        &self,
        theme: UtterTheme,
        window: &Window,
        cx: &mut Context<Self>,
        (min_height, font_size): (Pixels, Pixels),
        caret_on: bool,
        hint: Option<InlineHint<'_>>,
    ) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let is_empty = self.buffer.value.is_empty();
        let caret_color: Hsla = if focused && caret_on {
            theme.accent.into()
        } else {
            gpui::rgba(0x00000000).into()
        };

        let content: AnyElement = if is_empty && hint.is_none() {
            *self.last_layout.borrow_mut() = None;
            // Caret overlays cleanly at exact x=0 so placeholder NEVER shifts on focus or typing
            div()
                .relative()
                .flex()
                .items_center()
                .w_full()
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(2.0))
                        .w(px(2.0))
                        .h(font_size * 1.2)
                        .rounded(px(1.0))
                        .bg(caret_color),
                )
                .child(
                    div()
                        .when(!self.buffer.multiline, |el| el.whitespace_nowrap())
                        .text_color(theme.muted)
                        .child(self.placeholder.clone()),
                )
                .into_any_element()
        } else {
            let mut prediction = None;
            let sel_range = if focused && self.buffer.has_selection() {
                let r = self.buffer.selection_range();
                let start = self.buffer.value_byte_to_display_byte(r.start);
                let end = self.buffer.value_byte_to_display_byte(r.end);
                if start < end { Some(start..end) } else { None }
            } else {
                None
            };

            let selection_bg: Hsla = theme.selection.into();
            let styled = if let Some(hint) = hint {
                let start = self.buffer.value.len();
                let end = start + hint.suffix.len();
                let mut text = String::with_capacity(end);
                text.push_str(&self.buffer.value);
                text.push_str(&hint.suffix);
                prediction = hint
                    .marker
                    .map(|marker| (end - hint.suffix.trim_start().len(), marker));
                StyledText::new(text).with_highlights([(
                    start..end,
                    HighlightStyle {
                        color: Some(theme.muted.into()),
                        ..Default::default()
                    },
                )])
            } else if let Some(sel) = &sel_range {
                StyledText::new(self.buffer.display_text()).with_highlights(vec![(
                    sel.clone(),
                    HighlightStyle {
                        background_color: Some(selection_bg),
                        ..Default::default()
                    },
                )])
            } else {
                StyledText::new(self.buffer.display_text())
            };

            let cursor_display_index = if focused {
                Some(self.buffer.value_byte_to_display_byte(self.buffer.cursor))
            } else {
                None
            };
            let show_caret = focused && sel_range.is_none();

            let text_el = TextInputTextElement {
                styled_text: styled,
                prediction,
                layout_slot: self.last_layout.clone(),
                cursor_display_index,
                show_caret,
                caret_color,
                font_size,
                selection_range: sel_range,
                selection_bg,
                dragging: self.dragging,
                multiline: self.buffer.multiline,
                scroll_handle: self.scroll_handle.clone(),
                entity: cx.entity().downgrade(),
            };

            div()
                .when(self.buffer.multiline, |el| el.w_full())
                .when(!self.buffer.multiline, |el| {
                    el.min_w_full().whitespace_nowrap()
                })
                .text_color(theme.fg)
                .child(text_el)
                .into_any_element()
        };

        let mut root = div()
            .id(("text-input", cx.entity_id()))
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_key_down(cx.listener(Self::handle_key_down))
            .w_full()
            .min_h(min_height)
            .px_2p5()
            .py_1p5()
            .rounded(radius::MD)
            .font_family(FONT_SANS)
            .text_size(font_size)
            .line_height(typography::LEADING_NORMAL)
            .cursor_text()
            .child(content);

        if self.buffer.multiline {
            root = root
                .max_h(px(192.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll_handle);
        } else {
            root = root.overflow_x_scroll().track_scroll(&self.scroll_handle);
        }

        root
    }
}

struct TextInputTextElement {
    styled_text: StyledText,
    prediction: Option<(usize, PaintMarker)>,
    layout_slot: Rc<RefCell<Option<TextLayout>>>,
    cursor_display_index: Option<usize>,
    show_caret: bool,
    caret_color: Hsla,
    font_size: Pixels,
    selection_range: Option<Range<usize>>,
    selection_bg: Hsla,
    dragging: bool,
    multiline: bool,
    scroll_handle: ScrollHandle,
    entity: WeakEntity<TextInput>,
}

impl Element for TextInputTextElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.styled_text
            .request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.styled_text
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        *self.layout_slot.borrow_mut() = Some(self.styled_text.layout().clone());
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Paint subtle selection markers on empty lines included inside a multi-line selection
        if let Some(ref sel) = self.selection_range {
            let layout = self.styled_text.layout();
            let lh = layout.line_height();
            let mut line_origin = bounds.origin;
            let mut line_start_ix = 0usize;
            for line in layout.line_layouts() {
                let line_len = line.len();
                let line_h = line.size(lh).height;
                if line_len == 0 && line_start_ix >= sel.start && line_start_ix < sel.end {
                    window.paint_quad(
                        fill(
                            Bounds::new(line_origin, size(px(6.0), lh)),
                            self.selection_bg,
                        )
                        .corner_radii(px(2.0)),
                    );
                }
                line_origin.y += line_h;
                line_start_ix += line_len + 1;
            }
        }

        // Paint styled text (selection run backgrounds + glyphs)
        self.styled_text.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );

        // Layout and prepaint can run without a visible frame. A long draft can
        // also leave the suffix entirely below the input's scroll viewport.
        if let Some((start, marker)) = &self.prediction {
            let layout = self.styled_text.layout();
            if let Some(pos) = layout.position_for_index(*start) {
                let clip = window.content_mask().bounds;
                if pos.y < clip.bottom() && bounds.intersects(&clip) {
                    marker.shown();
                }
            }
        }

        // Auto-scroll to keep the cursor inside the viewport (even during selection),
        // and paint exact zero-shift caret overlay when focused and no range is selected.
        if let Some(disp_idx) = self.cursor_display_index {
            let layout = self.styled_text.layout();
            if let Some(pos) = layout.position_for_index(disp_idx) {
                let lh = layout.line_height();
                let vp = self.scroll_handle.bounds();
                let mut scrolled = false;
                if self.multiline {
                    if vp.size.height > Pixels::ZERO {
                        let pad = px(6.0);
                        let offset = self.scroll_handle.offset();
                        if pos.y + lh + pad > vp.bottom() {
                            let delta = (pos.y + lh + pad) - vp.bottom();
                            self.scroll_handle
                                .set_offset(point(offset.x, offset.y - delta));
                            scrolled = true;
                        } else if pos.y - pad < vp.top() {
                            let delta = vp.top() - (pos.y - pad);
                            self.scroll_handle
                                .set_offset(point(offset.x, (offset.y + delta).min(Pixels::ZERO)));
                            scrolled = true;
                        }
                    }
                } else if vp.size.width > Pixels::ZERO {
                    let pad = px(10.0);
                    let offset = self.scroll_handle.offset();
                    if pos.x + pad > vp.right() {
                        let delta = (pos.x + pad) - vp.right();
                        self.scroll_handle
                            .set_offset(point(offset.x - delta, offset.y));
                        scrolled = true;
                    } else if pos.x - pad < vp.left() {
                        let delta = vp.left() - (pos.x - pad);
                        self.scroll_handle
                            .set_offset(point((offset.x + delta).min(Pixels::ZERO), offset.y));
                        scrolled = true;
                    }
                }
                if scrolled {
                    cx.notify(self.entity.entity_id());
                }
                if self.show_caret && self.caret_color.a > 0.0 {
                    let caret_h = (self.font_size * 1.2).min(lh);
                    let caret_y = pos.y + (lh - caret_h) * 0.5;
                    let max_x = (bounds.right() - px(2.0)).max(bounds.left());
                    let caret_x = pos.x.clamp(bounds.left(), max_x);
                    window.paint_quad(
                        fill(
                            Bounds::new(point(caret_x, caret_y), size(px(2.0), caret_h)),
                            self.caret_color,
                        )
                        .corner_radii(px(1.0)),
                    );
                }
            }
        }

        // Window-level drag tracking so dragging outside the input box still smoothly selects text
        if self.dragging {
            let move_entity = self.entity.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let _ = move_entity.update(cx, |this, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.handle_mouse_drag(ev.position, cx);
                    } else if this.dragging {
                        this.dragging = false;
                        cx.notify();
                    }
                });
            });

            let up_entity = self.entity.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                if phase != DispatchPhase::Capture || ev.button != MouseButton::Left {
                    return;
                }
                let _ = up_entity.update(cx, |this, cx| {
                    if this.dragging {
                        this.dragging = false;
                        cx.notify();
                    }
                });
            });
        }
    }
}

/// Maps a window pixel point to the nearest UTF-8 byte boundary inside a prepainted `TextLayout`.
fn closest_index_in_layout(layout: &TextLayout, position: Point<Pixels>) -> usize {
    let bounds = layout.bounds();
    if position.y < bounds.top() {
        return 0;
    }

    let line_height = layout.line_height();
    let lines = layout.line_layouts();
    let mut line_origin = bounds.origin;
    let mut line_start_ix = 0usize;

    for line in &lines {
        let line_size = line.size(line_height);
        let line_bottom = line_origin.y + line_size.height;
        if position.y >= line_bottom {
            line_origin.y = line_bottom;
            line_start_ix += line.len() + 1;
        } else {
            let mut pos_in_line = position - line_origin;
            if pos_in_line.y < Pixels::ZERO {
                pos_in_line.y = Pixels::ZERO;
            }
            let local_ix = match line.closest_index_for_position(pos_in_line, line_height) {
                Ok(ix) | Err(ix) => ix,
            };
            return line_start_ix + local_ix;
        }
    }

    line_start_ix.saturating_sub(1)
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_styled(
            UtterTheme::light(),
            window,
            cx,
            px(28.0),
            typography::MD,
            true,
        )
    }
}

#[cfg(test)]
mod prediction_edits {
    use super::TextBuffer;

    #[test]
    fn accepting_and_switching_are_independent_undo_steps() {
        let mut buffer = TextBuffer::new(true);
        buffer.insert_str("ré");
        buffer.complete("réviser");
        buffer.complete("再試行");
        assert_eq!(buffer.cursor, "再試行".len());
        assert!(!buffer.has_selection());
        assert!(buffer.undo());
        assert_eq!(buffer.value, "réviser");
        assert!(buffer.undo());
        assert_eq!(buffer.value, "ré");
        assert!(buffer.redo());
        assert_eq!(buffer.value, "réviser");
    }

    #[test]
    fn ghost_hit_testing_stops_at_the_real_draft() {
        let mut buffer = TextBuffer::new(true);
        buffer.set_value("走");
        assert_eq!(buffer.display_byte_to_value_byte("走る".len()), "走".len());
    }

    #[test]
    fn delete_to_line_start_respects_multiline_and_undo() {
        let mut buffer = TextBuffer::new(true);
        buffer.set_value("first line\nsecond line");
        buffer.set_cursor("first line\nsecond".len(), false);
        assert!(buffer.delete_to_line_start());
        assert_eq!(buffer.value, "first line\n line");
        assert_eq!(buffer.cursor, "first line\n".len());
        // Already at column 0 on line 2: no-op (does not swallow the newline).
        assert!(!buffer.delete_to_line_start());
        assert!(buffer.undo());
        assert_eq!(buffer.value, "first line\nsecond line");
    }
}
