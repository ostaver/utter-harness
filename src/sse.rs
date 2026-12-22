/// Line-delimited SSE parser for OpenAI-compatible streams.
/// Tolerant of CRLF, standalone CR, UTF-8 BOM, comments, and payloads split
/// across chunks. Consecutive `data:` lines of a single event are joined with
/// `\n` before dispatch (SSE spec), and events dispatch at the blank-line
/// boundary (and at `flush` for a trailing partial event). Bounded to prevent
/// OOM on misbehaving endpoints; a tripped bound is surfaced via `overflowed`.
const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
/// Cap on the joined `data:` payload of a single event (an event that never
/// sees a blank line must not accumulate without bound either).
const MAX_EVENT_DATA_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
struct SseState {
    bom_checked: bool,
    /// `data:` lines of the event currently being assembled.
    pending_data: Vec<String>,
    /// Total bytes accumulated in `pending_data` (for the event-size cap).
    pending_total: usize,
    /// Sticky: a line or event exceeded a cap and data was dropped; the caller
    /// should surface an error instead of presenting a silently truncated
    /// response.
    overflowed: bool,
    malformed: bool,
}

impl SseState {
    fn consume_line(&mut self, raw: &[u8], out: &mut Vec<String>) {
        let mut line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if !self.bom_checked {
            // Only the stream's first line may carry a BOM. Deferring this
            // until a complete line arrives also handles a BOM split across
            // network chunks without stripping BOMs inside later payloads.
            self.bom_checked = true;
            line = line.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(line);
        }
        if line.is_empty() {
            // Blank line: dispatch the assembled event (SSE spec).
            if !self.pending_data.is_empty() {
                out.push(std::mem::take(&mut self.pending_data).join("\n"));
                self.pending_total = 0;
            }
            return;
        }
        if line.first() == Some(&b':') {
            // Comment line.
            return;
        }
        let rest = if line == b"data" {
            Some(&[][..])
        } else {
            line.strip_prefix(b"data:")
        };
        if let Some(rest) = rest {
            // SSE removes at most one space after the colon. Every other
            // byte, including trailing whitespace and empty values, belongs
            // to the payload. Never replace corrupt bytes inside JSON strings.
            let rest = rest.strip_prefix(b" ").unwrap_or(rest);
            let Ok(data) = std::str::from_utf8(rest) else {
                self.malformed = true;
                return;
            };
            let separator = usize::from(!self.pending_data.is_empty());
            let added = data.len().saturating_add(separator);
            if self.pending_total.saturating_add(added) > MAX_EVENT_DATA_BYTES {
                self.overflowed = true;
                self.pending_data.clear();
                self.pending_total = 0;
                return;
            }
            self.pending_total += added;
            self.pending_data.push(data.to_string());
        }
    }
}

#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    scan_pos: usize,
    state: SseState,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when the buffer cap tripped and part of the stream was dropped.
    pub fn overflowed(&self) -> bool {
        self.state.overflowed
    }

    pub fn malformed(&self) -> bool {
        self.state.malformed
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let slice = bytes;
        if self.buf.len().saturating_add(slice.len()) > MAX_SSE_BUFFER_BYTES {
            // Hard safety cap: drop the runaway non-delimited buffer to
            // prevent OOM. The in-flight event is abandoned too — keeping its
            // partial data lines would splice them onto the first post-overflow
            // event (the joined payload would then fail JSON parsing and the
            // real event would be dropped).
            self.state.overflowed = true;
            self.buf.clear();
            self.scan_pos = 0;
            self.state.pending_data.clear();
            self.state.pending_total = 0;
            return Vec::new();
        }
        self.buf.extend_from_slice(slice);

        let mut events = Vec::new();
        let mut line_start = 0usize;
        let mut i = self.scan_pos;
        while i < self.buf.len() {
            let b = self.buf[i];
            if b == b'\n' || (b == b'\r' && i + 1 < self.buf.len() && self.buf[i + 1] != b'\n') {
                self.state
                    .consume_line(&self.buf[line_start..i], &mut events);
                line_start = i + 1;
                i += 1;
            } else {
                i += 1;
            }
        }
        if line_start > 0 {
            self.buf.drain(..line_start);
            self.scan_pos = self.buf.len().saturating_sub(1);
        } else {
            self.scan_pos = self.buf.len().saturating_sub(1);
        }
        events
    }

    pub fn flush(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        let rem = std::mem::take(&mut self.buf);
        self.scan_pos = 0;
        if !rem.is_empty() {
            self.state.consume_line(&rem, &mut events);
        }
        if !self.state.pending_data.is_empty() {
            events.push(std::mem::take(&mut self.state.pending_data).join("\n"));
            self.state.pending_total = 0;
        }
        events
    }
}
