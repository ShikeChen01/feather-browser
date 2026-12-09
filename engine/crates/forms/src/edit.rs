//! UTF-8 char-boundary-safe text editor for single-line `<input>` and
//! multi-line `<textarea>` controls.

/// Hard safety cap on text editor buffer size (16 MiB) to guard against OOM on
/// hostile inputs.
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Strips CR (`\r`) and LF (`\n`) characters (HTML single-line input sanitization).
pub(crate) fn strip_line_breaks(s: &str) -> String {
    if !s.contains(['\r', '\n']) {
        return s.to_owned();
    }
    let mut out = String::new();
    let _ = out.try_reserve(s.len());
    for ch in s.chars() {
        if ch != '\r' && ch != '\n' {
            out.push(ch);
        }
    }
    out
}

/// Normalizes CRLF (`\r\n`) and lone CR (`\r`) to LF (`\n`) (HTML `<textarea>` API value).
pub(crate) fn normalize_lf(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_owned();
    }
    let mut out = String::new();
    let _ = out.try_reserve(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Clamps `idx` downward to a valid UTF-8 character boundary within `s`.
#[inline]
fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Returns the byte offset of the UTF-8 character immediately preceding `idx`.
#[inline]
fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Returns the byte offset immediately after the UTF-8 character starting at `idx`.
#[inline]
fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Live text editing state with UTF-8 char-boundary-safe caret & selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEditState {
    text: String,
    anchor: usize,
    focus: usize,
    multiline: bool,
    password: bool,
}

impl TextEditState {
    /// Creates a new editor initialized with `initial`.
    ///
    /// When `multiline` is `false` (`<input>`), `\r` and `\n` are stripped.
    /// When `multiline` is `true` (`<textarea>`), `\r\n` and `\r` are
    /// normalized to `\n`. The caret starts collapsed at the end of the text.
    pub fn new(initial: &str, multiline: bool) -> Self {
        let mut text = if multiline {
            normalize_lf(initial)
        } else {
            strip_line_breaks(initial)
        };
        if text.len() > MAX_TEXT_BYTES {
            let cut = clamp_char_boundary(&text, MAX_TEXT_BYTES);
            text.truncate(cut);
        }
        let end = text.len();
        Self {
            text,
            anchor: end,
            focus: end,
            multiline,
            password: false,
        }
    }

    /// Creates a single-line password editor whose [`display_text`](Self::display_text)
    /// masks each Unicode scalar value with `'•'`.
    pub fn new_password(initial: &str) -> Self {
        let mut ed = Self::new(initial, false);
        ed.password = true;
        ed
    }

    /// Current text content.
    #[inline]
    pub fn value(&self) -> &str {
        &self.text
    }

    /// Selection anchor byte offset (always a valid UTF-8 char boundary).
    #[inline]
    pub fn anchor(&self) -> usize {
        clamp_char_boundary(&self.text, self.anchor)
    }

    /// Selection focus / caret byte offset (always a valid UTF-8 char boundary).
    #[inline]
    pub fn focus(&self) -> usize {
        clamp_char_boundary(&self.text, self.focus)
    }

    /// Alias for [`focus`](Self::focus).
    #[inline]
    pub fn caret(&self) -> usize {
        self.focus()
    }

    /// Ordered `(start, end)` byte range of the active selection.
    #[inline]
    pub fn selection_range(&self) -> (usize, usize) {
        let a = self.anchor();
        let f = self.focus();
        if a <= f { (a, f) } else { (f, a) }
    }

    /// Ordered `(start, end)` UTF-16 code-unit range of the active selection
    /// (matching HTML `selectionStart` / `selectionEnd`).
    pub fn selection_utf16_range(&self) -> (usize, usize) {
        let (start, end) = self.selection_range();
        let start_u16 = self
            .text
            .get(..start)
            .map_or(0, |s| s.encode_utf16().count());
        let sel_u16 = self
            .text
            .get(start..end)
            .map_or(0, |s| s.encode_utf16().count());
        (start_u16, start_u16 + sel_u16)
    }

    /// True if this editor preserves newlines (`<textarea>`).
    #[inline]
    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    /// True if [`display_text`](Self::display_text) masks characters with `'•'`.
    #[inline]
    pub fn is_password(&self) -> bool {
        self.password
    }

    /// Enables or disables password masking for [`display_text`](Self::display_text).
    pub fn set_password(&mut self, password: bool) {
        self.password = password;
    }

    /// True if a non-empty range is currently selected.
    #[inline]
    pub fn has_selection(&self) -> bool {
        self.anchor() != self.focus()
    }

    /// Length of the current text in UTF-16 code units (per HTML spec).
    pub fn utf16_len(&self) -> usize {
        self.text.encode_utf16().count()
    }

    /// The currently selected substring, or `""` when the caret is collapsed.
    pub fn selected_text(&self) -> &str {
        let (start, end) = self.selection_range();
        self.text.get(start..end).unwrap_or("")
    }

    /// Returns display text for rendering: masks every character with `'•'`
    /// when [`is_password`](Self::is_password) is true, otherwise returns the
    /// plain text value.
    pub fn display_text(&self) -> String {
        if self.password {
            self.masked_text()
        } else {
            self.text.clone()
        }
    }

    /// Replaces every Unicode scalar value in the current text with `'•'` (U+2022).
    pub fn masked_text(&self) -> String {
        let count = self.text.chars().count();
        let bullet_len = '•'.len_utf8();
        let mut out = String::new();
        if out.try_reserve(count.saturating_mul(bullet_len)).is_err() {
            return String::new();
        }
        for _ in 0..count {
            out.push('•');
        }
        out
    }

    /// Replaces the entire text value (applying single-line/multi-line newline
    /// sanitization) and collapses the caret to the end.
    pub fn set_value(&mut self, value: &str) {
        let mut sanitized = if self.multiline {
            normalize_lf(value)
        } else {
            strip_line_breaks(value)
        };
        if sanitized.len() > MAX_TEXT_BYTES {
            let cut = clamp_char_boundary(&sanitized, MAX_TEXT_BYTES);
            sanitized.truncate(cut);
        }
        let end = sanitized.len();
        self.text = sanitized;
        self.anchor = end;
        self.focus = end;
    }

    /// Sets selection `(anchor, focus)` byte offsets, clamped to valid UTF-8
    /// character boundaries.
    pub fn set_selection(&mut self, anchor: usize, focus: usize) {
        self.anchor = clamp_char_boundary(&self.text, anchor);
        self.focus = clamp_char_boundary(&self.text, focus);
    }

    /// Moves the collapsed caret to `byte_pos` (clamped to a valid UTF-8 char
    /// boundary).
    pub fn set_caret(&mut self, byte_pos: usize) {
        let pos = clamp_char_boundary(&self.text, byte_pos);
        self.anchor = pos;
        self.focus = pos;
    }

    /// Selects the entire buffer (`anchor = 0`, `focus = len`).
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.focus = self.text.len();
    }

    /// Deletes the active selection if non-empty. Returns `true` if text changed.
    pub fn delete_selection(&mut self) -> bool {
        let (start, end) = self.selection_range();
        if start == end {
            return false;
        }
        self.text.replace_range(start..end, "");
        self.anchor = start;
        self.focus = start;
        true
    }

    /// Inserts `s` at the caret (replacing any active selection), sanitizing
    /// line breaks according to `multiline` and enforcing `maxlength` in UTF-16
    /// code units (HTML §4.10.18.6).
    ///
    /// Returns `true` if the buffer changed.
    pub fn insert_str(&mut self, s: &str, maxlength: Option<usize>) -> bool {
        if s.is_empty() {
            return false;
        }
        let sanitized = if self.multiline {
            normalize_lf(s)
        } else {
            strip_line_breaks(s)
        };

        let (start, end) = self.selection_range();
        let had_selection = start != end;

        if sanitized.is_empty() {
            return if had_selection {
                self.delete_selection()
            } else {
                false
            };
        }

        let remaining_bytes_cap = MAX_TEXT_BYTES.saturating_sub(self.text.len() - (end - start));

        let accepted_byte_len = match maxlength {
            Some(max_u16) => {
                let prefix_u16 = self
                    .text
                    .get(..start)
                    .map_or(0, |p| p.encode_utf16().count());
                let suffix_u16 = self
                    .text
                    .get(end..)
                    .map_or(0, |p| p.encode_utf16().count());
                let existing_u16 = prefix_u16.saturating_add(suffix_u16);
                let budget_u16 = max_u16.saturating_sub(existing_u16);
                let mut used_u16 = 0usize;
                let mut byte_end = 0usize;
                for (idx, ch) in sanitized.char_indices() {
                    let ch_u16 = ch.len_utf16();
                    let next_bytes = idx + ch.len_utf8();
                    if used_u16.saturating_add(ch_u16) > budget_u16
                        || next_bytes > remaining_bytes_cap
                    {
                        break;
                    }
                    used_u16 += ch_u16;
                    byte_end = next_bytes;
                }
                byte_end
            }
            None => {
                if sanitized.len() <= remaining_bytes_cap {
                    sanitized.len()
                } else {
                    clamp_char_boundary(&sanitized, remaining_bytes_cap)
                }
            }
        };

        let to_insert = sanitized.get(..accepted_byte_len).unwrap_or("");
        if to_insert.is_empty() && !had_selection {
            return false;
        }

        let net_growth = to_insert.len().saturating_sub(end - start);
        if net_growth > 0 && self.text.try_reserve(net_growth).is_err() {
            return false;
        }

        self.text.replace_range(start..end, to_insert);
        let new_pos = start + to_insert.len();
        self.anchor = new_pos;
        self.focus = new_pos;
        true
    }

    /// Deletes the active selection, or the character before the caret.
    /// Returns `true` if text changed.
    pub fn backspace(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        let pos = self.focus();
        if pos == 0 {
            return false;
        }
        let prev = prev_char_boundary(&self.text, pos);
        self.text.replace_range(prev..pos, "");
        self.anchor = prev;
        self.focus = prev;
        true
    }

    /// Deletes the active selection, or the character after the caret.
    /// Returns `true` if text changed.
    pub fn delete_forward(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        let pos = self.focus();
        if pos >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, pos);
        self.text.replace_range(pos..next, "");
        self.anchor = pos;
        self.focus = pos;
        true
    }

    /// Moves the caret one character left (or collapses to the left edge of an
    /// active selection when `extend_selection` is `false`).
    pub fn move_left(&mut self, extend_selection: bool) {
        if !extend_selection && self.has_selection() {
            let (start, _) = self.selection_range();
            self.anchor = start;
            self.focus = start;
            return;
        }
        let prev = prev_char_boundary(&self.text, self.focus());
        self.focus = prev;
        if !extend_selection {
            self.anchor = prev;
        }
    }

    /// Moves the caret one character right (or collapses to the right edge of
    /// an active selection when `extend_selection` is `false`).
    pub fn move_right(&mut self, extend_selection: bool) {
        if !extend_selection && self.has_selection() {
            let (_, end) = self.selection_range();
            self.anchor = end;
            self.focus = end;
            return;
        }
        let next = next_char_boundary(&self.text, self.focus());
        self.focus = next;
        if !extend_selection {
            self.anchor = next;
        }
    }

    /// Moves the caret to the start of the current line (or start of buffer in
    /// single-line mode).
    pub fn move_home(&mut self, extend_selection: bool) {
        let target = if self.multiline {
            let pos = self.focus();
            self.text
                .get(..pos)
                .and_then(|prefix| prefix.rfind('\n').map(|idx| idx + 1))
                .unwrap_or(0)
        } else {
            0
        };
        self.focus = target;
        if !extend_selection {
            self.anchor = target;
        }
    }

    /// Moves the caret to the end of the current line (or end of buffer in
    /// single-line mode).
    pub fn move_end(&mut self, extend_selection: bool) {
        let target = if self.multiline {
            let pos = self.focus();
            self.text
                .get(pos..)
                .and_then(|suffix| suffix.find('\n').map(|rel| pos + rel))
                .unwrap_or(self.text.len())
        } else {
            self.text.len()
        };
        self.focus = target;
        if !extend_selection {
            self.anchor = target;
        }
    }

    /// Moves the caret to the very start of the buffer (byte 0).
    pub fn move_doc_start(&mut self, extend_selection: bool) {
        self.focus = 0;
        if !extend_selection {
            self.anchor = 0;
        }
    }

    /// Moves the caret to the very end of the buffer.
    pub fn move_doc_end(&mut self, extend_selection: bool) {
        let end = self.text.len();
        self.focus = end;
        if !extend_selection {
            self.anchor = end;
        }
    }
}
