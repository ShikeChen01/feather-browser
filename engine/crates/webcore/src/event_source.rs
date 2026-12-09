//! `EventSource` stream parsing (WHATWG HTML §9.2.6 "Interpreting an event
//! stream"): `text/event-stream` bytes in, `MessageEvent` data out.
//!
//! [`EventStreamParser`] is incremental: feed it network chunks of any size
//! (a UTF-8 sequence or a CR LF pair may be split across chunks) and it
//! returns the events whose terminating blank line has arrived. Every buffer
//! is bounded by [`EventStreamLimits`]; exceeding one puts the parser in a
//! failed state and returns [`EventStreamError`], and the host then fails the
//! connection (HTML §9.2.3 "fail the connection"), so a hostile server cannot
//! grow memory without bound by never ending a line or an event.
//!
//! Connection management (`readyState`, reconnection, `Last-Event-ID`
//! request headers) belongs to the host; this module reports the values it
//! needs: [`EventStreamParser::last_event_id`] and
//! [`EventStreamParser::reconnection_time_ms`].

use std::fmt;

/// Default cap on one line (field name plus value), in bytes of UTF-8.
pub const DEFAULT_MAX_LINE_BYTES: usize = 1 << 20;
/// Default cap on one event's data buffer, in bytes of UTF-8.
pub const DEFAULT_MAX_EVENT_DATA_BYTES: usize = 16 << 20;
/// Default cap on the event type and last-event-ID buffers, in bytes.
pub const DEFAULT_MAX_FIELD_BYTES: usize = 64 << 10;

/// Buffer bounds of an [`EventStreamParser`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EventStreamLimits {
    pub max_line_bytes: usize,
    pub max_event_data_bytes: usize,
    pub max_field_bytes: usize,
}

impl Default for EventStreamLimits {
    fn default() -> Self {
        Self {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_event_data_bytes: DEFAULT_MAX_EVENT_DATA_BYTES,
            max_field_bytes: DEFAULT_MAX_FIELD_BYTES,
        }
    }
}

/// Why the parser stopped. Once returned, every later
/// [`EventStreamParser::feed`] returns the same error.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EventStreamError {
    /// A line exceeded [`EventStreamLimits::max_line_bytes`].
    LineTooLong,
    /// An event's data exceeded [`EventStreamLimits::max_event_data_bytes`].
    EventTooLarge,
    /// An `event` or `id` value exceeded [`EventStreamLimits::max_field_bytes`].
    FieldTooLong,
    /// An allocation failed.
    OutOfMemory,
}

impl fmt::Display for EventStreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::LineTooLong => "event stream line exceeds the size limit",
            Self::EventTooLarge => "event stream event data exceeds the size limit",
            Self::FieldTooLong => "event stream event type or id exceeds the size limit",
            Self::OutOfMemory => "out of memory while parsing the event stream",
        })
    }
}

impl std::error::Error for EventStreamError {}

/// One event to dispatch: a `MessageEvent` named `event_type` whose `data`
/// and `lastEventId` are given (the host supplies `origin`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StreamEvent {
    /// The event type (`"message"` unless an `event` field set it).
    pub event_type: String,
    pub data: String,
    pub last_event_id: String,
}

/// The incremental `text/event-stream` parser. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct EventStreamParser {
    limits: EventStreamLimits,
    /// Bytes of an incomplete UTF-8 sequence at the end of the last chunk.
    pending_utf8: [u8; 4],
    pending_len: u8,
    /// Still expecting a possible leading BOM.
    at_stream_start: bool,
    /// The previous chunk ended in CR: a leading LF belongs to that line end.
    after_cr: bool,
    line: String,
    data: String,
    event_type: String,
    last_event_id_buffer: String,
    last_event_id: String,
    reconnection_time_ms: Option<u64>,
    failed: Option<EventStreamError>,
}

impl Default for EventStreamParser {
    fn default() -> Self {
        Self::new()
    }
}

fn push_bounded(
    buf: &mut String,
    s: &str,
    max: usize,
    too_big: EventStreamError,
) -> Result<(), EventStreamError> {
    let new_len = buf.len().checked_add(s.len()).ok_or(too_big)?;
    if new_len > max {
        return Err(too_big);
    }
    buf.try_reserve(s.len())
        .map_err(|_| EventStreamError::OutOfMemory)?;
    buf.push_str(s);
    Ok(())
}

impl EventStreamParser {
    pub fn new() -> Self {
        Self::with_limits(EventStreamLimits::default())
    }

    pub fn with_limits(limits: EventStreamLimits) -> Self {
        Self {
            limits,
            pending_utf8: [0; 4],
            pending_len: 0,
            at_stream_start: true,
            after_cr: false,
            line: String::new(),
            data: String::new(),
            event_type: String::new(),
            last_event_id_buffer: String::new(),
            last_event_id: String::new(),
            reconnection_time_ms: None,
            failed: None,
        }
    }

    /// The event source's last event ID string (sent as `Last-Event-ID` when
    /// reconnecting).
    pub fn last_event_id(&self) -> &str {
        &self.last_event_id
    }

    /// The reconnection time the stream last set with a `retry` field.
    pub fn reconnection_time_ms(&self) -> Option<u64> {
        self.reconnection_time_ms
    }

    /// The error that stopped the parser, if any.
    pub fn error(&self) -> Option<EventStreamError> {
        self.failed
    }

    /// Bytes currently buffered (line, data and field buffers).
    pub fn buffered_bytes(&self) -> usize {
        self.line.len() + self.data.len() + self.event_type.len() + self.last_event_id_buffer.len()
    }

    /// Prepares for a new connection to the same source (reconnection):
    /// discards the partial line and event and expects a new BOM, but keeps
    /// the last event ID and the reconnection time.
    pub fn reset_for_reconnect(&mut self) {
        self.pending_len = 0;
        self.at_stream_start = true;
        self.after_cr = false;
        self.line.clear();
        self.data.clear();
        self.event_type.clear();
        self.last_event_id_buffer.clone_from(&self.last_event_id);
        self.failed = None;
    }

    /// Feeds the next chunk of the response body, appending every event it
    /// completes to `out`.
    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<StreamEvent>) -> Result<(), EventStreamError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let result = self.feed_inner(chunk, out);
        if let Err(e) = result {
            self.failed = Some(e);
            self.line = String::new();
            self.data = String::new();
        }
        result
    }

    /// The end of the response body. An event without its terminating
    /// blank line is discarded (HTML §9.2.6), as is a partial line.
    pub fn finish(&mut self) {
        self.pending_len = 0;
        self.after_cr = false;
        self.line.clear();
        self.data.clear();
        self.event_type.clear();
    }

    fn feed_inner(&mut self, chunk: &[u8], out: &mut Vec<StreamEvent>) -> Result<(), EventStreamError> {
        let mut rest = chunk;
        // Complete a UTF-8 sequence split by the previous chunk.
        while self.pending_len > 0 {
            let Some((&b, tail)) = rest.split_first() else {
                return Ok(());
            };
            let len = usize::from(self.pending_len);
            if len >= 4 {
                self.pending_len = 0;
                continue;
            }
            let mut buf = self.pending_utf8;
            buf[len] = b;
            match std::str::from_utf8(&buf[..=len]) {
                Ok(s) => {
                    self.pending_len = 0;
                    rest = tail;
                    self.process_text(s, out)?;
                }
                Err(e) if e.error_len().is_none() => {
                    // Still incomplete: the sequence needs more bytes.
                    self.pending_utf8 = buf;
                    self.pending_len += 1;
                    rest = tail;
                }
                Err(_) => {
                    // The pending bytes are a maximal invalid subpart: one
                    // U+FFFD, and the byte that broke them is decoded afresh.
                    self.pending_len = 0;
                    self.process_text("\u{FFFD}", out)?;
                }
            }
        }
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => return self.process_text(s, out),
                Err(e) => {
                    let (valid, after) = rest.split_at(e.valid_up_to());
                    self.process_text(std::str::from_utf8(valid).unwrap_or(""), out)?;
                    match e.error_len() {
                        Some(n) => {
                            self.process_text("\u{FFFD}", out)?;
                            rest = after.get(n..).unwrap_or(&[]);
                        }
                        None => {
                            // An incomplete sequence at the end: keep it.
                            let n = after.len().min(3);
                            self.pending_utf8[..n].copy_from_slice(&after[..n]);
                            self.pending_len = n as u8;
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    fn process_text(&mut self, mut s: &str, out: &mut Vec<StreamEvent>) -> Result<(), EventStreamError> {
        if s.is_empty() {
            return Ok(());
        }
        if self.at_stream_start {
            self.at_stream_start = false;
            s = s.strip_prefix('\u{FEFF}').unwrap_or(s);
        }
        if self.after_cr {
            self.after_cr = false;
            s = s.strip_prefix('\n').unwrap_or(s);
        }
        while let Some(i) = s.find(['\r', '\n']) {
            let (piece, after) = s.split_at(i);
            push_bounded(&mut self.line, piece, self.limits.max_line_bytes, EventStreamError::LineTooLong)?;
            let line = std::mem::take(&mut self.line);
            self.process_line(&line, out)?;
            self.line = line;
            self.line.clear();
            if let Some(rest) = after.strip_prefix("\r\n") {
                s = rest;
            } else if after == "\r" {
                // The LF of a CR LF pair may start the next chunk.
                self.after_cr = true;
                s = "";
            } else {
                s = after.get(1..).unwrap_or("");
            }
        }
        push_bounded(&mut self.line, s, self.limits.max_line_bytes, EventStreamError::LineTooLong)
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<StreamEvent>) -> Result<(), EventStreamError> {
        if line.is_empty() {
            return self.dispatch(out);
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match line.find(':') {
            Some(i) => {
                let value = &line[i + 1..];
                (&line[..i], value.strip_prefix(' ').unwrap_or(value))
            }
            None => (line, ""),
        };
        match field {
            "event" => {
                self.event_type.clear();
                push_bounded(
                    &mut self.event_type,
                    value,
                    self.limits.max_field_bytes,
                    EventStreamError::FieldTooLong,
                )?;
            }
            "data" => {
                let max = self.limits.max_event_data_bytes;
                push_bounded(&mut self.data, value, max, EventStreamError::EventTooLarge)?;
                push_bounded(&mut self.data, "\n", max, EventStreamError::EventTooLarge)?;
            }
            "id" => {
                if !value.contains('\0') {
                    self.last_event_id_buffer.clear();
                    push_bounded(
                        &mut self.last_event_id_buffer,
                        value,
                        self.limits.max_field_bytes,
                        EventStreamError::FieldTooLong,
                    )?;
                }
            }
            "retry" => {
                if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
                    // Saturate absurdly long digit strings instead of failing.
                    let ms = value.bytes().fold(0u64, |acc, b| {
                        acc.saturating_mul(10).saturating_add(u64::from(b - b'0'))
                    });
                    self.reconnection_time_ms = Some(ms);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// HTML §9.2.6 "dispatch the event".
    fn dispatch(&mut self, out: &mut Vec<StreamEvent>) -> Result<(), EventStreamError> {
        // Step 1: the last event ID string is updated even when no event is
        // dispatched.
        if self.last_event_id != self.last_event_id_buffer {
            self.last_event_id.clear();
            self.last_event_id
                .try_reserve(self.last_event_id_buffer.len())
                .map_err(|_| EventStreamError::OutOfMemory)?;
            self.last_event_id.push_str(&self.last_event_id_buffer);
        }
        // Step 2.
        if self.data.is_empty() {
            self.event_type.clear();
            return Ok(());
        }
        // Step 3: drop the final LF.
        if self.data.ends_with('\n') {
            self.data.pop();
        }
        out.try_reserve(1).map_err(|_| EventStreamError::OutOfMemory)?;
        let mut last_event_id = String::new();
        last_event_id
            .try_reserve_exact(self.last_event_id.len())
            .map_err(|_| EventStreamError::OutOfMemory)?;
        last_event_id.push_str(&self.last_event_id);
        let event_type = if self.event_type.is_empty() {
            String::from("message")
        } else {
            std::mem::take(&mut self.event_type)
        };
        out.push(StreamEvent {
            event_type,
            data: std::mem::take(&mut self.data),
            last_event_id,
        });
        self.event_type.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(chunks: &[&[u8]]) -> (Vec<StreamEvent>, EventStreamParser) {
        let mut p = EventStreamParser::new();
        let mut out = Vec::new();
        for c in chunks {
            assert!(p.feed(c, &mut out).is_ok());
        }
        (out, p)
    }

    fn ev(t: &str, d: &str, id: &str) -> StreamEvent {
        StreamEvent {
            event_type: t.into(),
            data: d.into(),
            last_event_id: id.into(),
        }
    }

    #[test]
    fn spec_examples() {
        // HTML §9.2.6 examples.
        let (out, p) = parse_all(&[b"data: YHOO\ndata: +2\ndata: 10\n\n"]);
        assert_eq!(out, vec![ev("message", "YHOO\n+2\n10", "")]);
        assert_eq!(p.last_event_id(), "");
        let (out, p) = parse_all(&[
            b": test stream\n\ndata: first event\nid: 1\n\ndata:second event\nid\n\ndata:  third event\n\n",
        ]);
        assert_eq!(
            out,
            vec![
                ev("message", "first event", "1"),
                ev("message", "second event", ""),
                ev("message", " third event", ""),
            ]
        );
        assert_eq!(p.last_event_id(), "");
        let (out, _) = parse_all(&[b"data\n\ndata\ndata\n\ndata:"]);
        assert_eq!(out, vec![ev("message", "", ""), ev("message", "\n", "")]);
        let (out, _) = parse_all(&[b"data:test\n\ndata: test\n\n"]);
        assert_eq!(out, vec![ev("message", "test", ""), ev("message", "test", "")]);
    }

    #[test]
    fn event_type_id_and_retry() {
        let (out, p) = parse_all(&[b"event: add\nid: 7\nretry: 2500\ndata: x\n\nretry: 12a\ndata: y\n\n"]);
        assert_eq!(out, vec![ev("add", "x", "7"), ev("message", "y", "7")]);
        assert_eq!(p.reconnection_time_ms(), Some(2500));
        // An id containing NUL is ignored; an id-only block still updates
        // the last event ID without dispatching.
        let (out, p) = parse_all(&[b"id: a\0b\ndata: z\n\nid: 9\n\n"]);
        assert_eq!(out, vec![ev("message", "z", "")]);
        assert_eq!(p.last_event_id(), "9");
        // An event field without data resets the type.
        let (out, _) = parse_all(&[b"event: x\n\ndata: d\n\n"]);
        assert_eq!(out, vec![ev("message", "d", "")]);
        // Unknown fields and field names are case-sensitive.
        let (out, _) = parse_all(&[b"Data: no\nfoo: bar\ndata: yes\n\n"]);
        assert_eq!(out, vec![ev("message", "yes", "")]);
    }

    #[test]
    fn line_endings_and_chunk_splits() {
        let (out, _) = parse_all(&[b"data: a\r\ndata: b\rdata: c\n\r\n"]);
        assert_eq!(out, vec![ev("message", "a\nb\nc", "")]);
        // CR at the end of a chunk, LF at the start of the next: one line end.
        let (out, _) = parse_all(&[b"data: a\r", b"\ndata: b\r", b"\r", b"\n"]);
        assert_eq!(out, vec![ev("message", "a\nb", "")]);
        // Byte-at-a-time delivery with a multibyte character and a BOM.
        let input = "\u{FEFF}data: \u{20AC}\u{1F600}\n\n".as_bytes();
        let chunks: Vec<&[u8]> = input.chunks(1).collect();
        let (out, _) = parse_all(&chunks);
        assert_eq!(out, vec![ev("message", "\u{20AC}\u{1F600}", "")]);
        // Only one leading BOM is stripped; a later one is data.
        let (out, _) = parse_all(&["\u{FEFF}\u{FEFF}data: x\n\n".as_bytes()]);
        assert!(out.is_empty(), "second BOM makes an unknown field name");
    }

    #[test]
    fn invalid_utf8_and_incomplete_event() {
        let (out, mut p) = parse_all(&[b"data: \xFF\xE2\x82\n\n", b"data: \xE2\x82", b"\xAC\n\ndata: partial"]);
        assert_eq!(out, vec![ev("message", "\u{FFFD}\u{FFFD}", ""), ev("message", "\u{20AC}", "")]);
        p.finish();
        let mut more = Vec::new();
        assert!(p.feed(b"\n\n", &mut more).is_ok());
        assert!(more.is_empty(), "the partial event was discarded at end of stream");
        // A split sequence broken by an invalid continuation byte.
        let (out, _) = parse_all(&[b"data: \xE2", b"A\n\n"]);
        assert_eq!(out, vec![ev("message", "\u{FFFD}A", "")]);
    }

    #[test]
    fn bounded_buffers_fail_the_stream() {
        let limits = EventStreamLimits {
            max_line_bytes: 16,
            max_event_data_bytes: 20,
            max_field_bytes: 4,
        };
        let mut out = Vec::new();
        let mut p = EventStreamParser::with_limits(limits);
        assert_eq!(p.feed(&[b'x'; 17], &mut out), Err(EventStreamError::LineTooLong));
        assert_eq!(p.feed(b"\n\n", &mut out), Err(EventStreamError::LineTooLong), "sticky");
        assert_eq!(p.buffered_bytes(), 0);
        let mut p = EventStreamParser::with_limits(limits);
        assert_eq!(
            p.feed(b"data: 0123456789\ndata: 0123456789\n", &mut out),
            Err(EventStreamError::EventTooLarge)
        );
        let mut p = EventStreamParser::with_limits(limits);
        assert_eq!(p.feed(b"id: 12345\n", &mut out), Err(EventStreamError::FieldTooLong));
        // Never-ending line over many chunks.
        let mut p = EventStreamParser::new();
        let chunk = vec![b'a'; 64 * 1024];
        let mut result = Ok(());
        for _ in 0..100 {
            result = p.feed(&chunk, &mut out);
            if result.is_err() {
                break;
            }
        }
        assert_eq!(result, Err(EventStreamError::LineTooLong));
        assert!(out.is_empty());
        // Reconnecting clears the failure and keeps the last event id.
        let mut p = EventStreamParser::new();
        assert!(p.feed(b"id: 5\ndata: a\n\ndata: half", &mut out).is_ok());
        p.reset_for_reconnect();
        assert!(p.feed(b"data: b\n\n", &mut out).is_ok());
        assert_eq!(out.last(), Some(&ev("message", "b", "5")));
    }

    #[test]
    fn random_bytes_never_panic_and_stay_bounded() {
        // Deterministic LCG; the alphabet is weighted towards the bytes the
        // parser cares about.
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (state >> 33) as u32
        };
        let alphabet: &[u8] = b"\r\n:\x00 data:event:id:retry:9\xEF\xBB\xBF\xE2\x82\xAC\xF0\x9F\x98\x80\xFF\x80a";
        let limits = EventStreamLimits {
            max_line_bytes: 256,
            max_event_data_bytes: 1024,
            max_field_bytes: 64,
        };
        for _ in 0..200 {
            let mut p = EventStreamParser::with_limits(limits);
            let mut out = Vec::new();
            for _ in 0..50 {
                let len = (next() % 64) as usize;
                let chunk: Vec<u8> = (0..len)
                    .map(|_| alphabet[(next() as usize) % alphabet.len()])
                    .collect();
                if p.feed(&chunk, &mut out).is_err() {
                    break;
                }
                assert!(p.buffered_bytes() <= 256 + 1024 + 128);
            }
            for e in &out {
                assert!(e.data.len() <= 1024 && e.event_type.len() <= 64 && e.last_event_id.len() <= 64);
            }
            p.finish();
        }
    }
}
