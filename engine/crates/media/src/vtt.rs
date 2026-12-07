//! Pure-Rust W3C WebVTT subtitle parser and HTML5 `<track>` (`TextTrack`) types.
//!
//! Strictly `#![forbid(unsafe_code)]`, panic-free on untrusted input, and memory
//! bounded by [`MAX_VTT_BYTES`] (8 MiB) and [`MAX_VTT_CUES`] (100,000 cues).

#![forbid(unsafe_code)]

use crate::error::{Error, ErrorKind, Result};

/// Maximum input size accepted by [`parse_webvtt`] (8 MiB).
pub const MAX_VTT_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of cues accepted in a single WebVTT track (100,000 cues).
pub const MAX_VTT_CUES: usize = 100_000;

/// Cue writing direction (`vertical:rl` / `vertical:lr`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WritingDirection {
    #[default]
    Horizontal,
    VerticalRl,
    VerticalLr,
}

/// Cue text alignment (`align:start|center|end|left|right`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CueAlign {
    Start,
    #[default]
    Center,
    End,
    Left,
    Right,
}

/// Cue line placement (`line:auto | <percentage>% | <line-number>`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CueLine {
    #[default]
    Auto,
    Percentage(f64),
    LineNumber(f64),
}

/// Parsed W3C WebVTT cue positioning and layout settings.
#[derive(Clone, Debug, PartialEq)]
pub struct WebVttSettings {
    pub vertical: WritingDirection,
    pub line: CueLine,
    /// Horizontal/vertical cue box position percentage in `[0.0, 100.0]`, or
    /// `None` for automatic positioning.
    pub position: Option<f64>,
    /// Cue box size percentage in `[0.0, 100.0]` (default `100.0`).
    pub size: f64,
    pub align: CueAlign,
    /// Optional `region:<id>` target identifier.
    pub region: Option<String>,
}

impl Default for WebVttSettings {
    fn default() -> Self {
        Self {
            vertical: WritingDirection::Horizontal,
            line: CueLine::Auto,
            position: None,
            size: 100.0,
            align: CueAlign::Center,
            region: None,
        }
    }
}

/// A single timed subtitle cue parsed from a WebVTT file.
#[derive(Clone, Debug, PartialEq)]
pub struct WebVttCue {
    /// Optional cue identifier line preceding the timing line.
    pub id: Option<String>,
    /// Cue start time in seconds (inclusive).
    pub start_secs: f64,
    /// Cue end time in seconds (exclusive; guaranteed `>= start_secs`).
    pub end_secs: f64,
    /// Raw multi-line cue payload (joined with `'\n'`, preserving WebVTT cue
    /// markup tags such as `<b>`, `<c.cls>`, `<v Speaker>`, and timestamps).
    pub text: String,
    /// Parsed cue layout settings.
    pub settings: WebVttSettings,
}

impl WebVttCue {
    /// Returns `true` when this cue is active at `time_secs` (`start <= t < end`).
    #[inline]
    pub fn is_active_at(&self, time_secs: f64) -> bool {
        time_secs.is_finite() && self.start_secs <= time_secs && time_secs < self.end_secs
    }

    /// Returns the cue payload with WebVTT markup tags (`<b>`, `<i>`, `<u>`,
    /// `<c.cls>`, `<v Speaker>`, `<00:01.000>`, etc.) stripped and WebVTT HTML
    /// character references (`&amp;`, `&lt;`, `&gt;`, `&nbsp;`, `&lrm;`,
    /// `&rlm;`) unescaped.
    pub fn plain_text(&self) -> String {
        strip_cue_markup(&self.text)
    }
}

/// A parsed W3C WebVTT track containing ordered subtitle cues.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WebVttTrack {
    pub cues: Vec<WebVttCue>,
}

impl WebVttTrack {
    /// Returns all cues active at `time_secs` (`start_secs <= time_secs < end_secs`),
    /// preserving source order and supporting overlapping cues.
    pub fn active_cues_at(&self, time_secs: f64) -> Vec<&WebVttCue> {
        if !time_secs.is_finite() {
            return Vec::new();
        }
        self.cues
            .iter()
            .filter(|cue| cue.is_active_at(time_secs))
            .collect()
    }
}

/// HTML5 `TextTrackKind` (`<track kind="...">`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextTrackKind {
    #[default]
    Subtitles,
    Captions,
    Descriptions,
    Chapters,
    Metadata,
}

impl TextTrackKind {
    /// Parses an HTML `<track kind="...">` attribute value (case-insensitive),
    /// defaulting to [`TextTrackKind::Subtitles`] per HTML5.
    pub fn from_html_attr(value: &str) -> Self {
        if value.eq_ignore_ascii_case("captions") {
            Self::Captions
        } else if value.eq_ignore_ascii_case("descriptions") {
            Self::Descriptions
        } else if value.eq_ignore_ascii_case("chapters") {
            Self::Chapters
        } else if value.eq_ignore_ascii_case("metadata") {
            Self::Metadata
        } else {
            Self::Subtitles
        }
    }

    /// Canonical lowercase HTML5 string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subtitles => "subtitles",
            Self::Captions => "captions",
            Self::Descriptions => "descriptions",
            Self::Chapters => "chapters",
            Self::Metadata => "metadata",
        }
    }
}

/// HTML5 `TextTrackMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextTrackMode {
    #[default]
    Disabled,
    Hidden,
    Showing,
}

impl TextTrackMode {
    /// Parses a `TextTrack.mode` string (`"disabled"`, `"hidden"`, `"showing"`).
    pub fn from_html_attr(value: &str) -> Option<Self> {
        match value {
            "disabled" => Some(Self::Disabled),
            "hidden" => Some(Self::Hidden),
            "showing" => Some(Self::Showing),
            _ => None,
        }
    }

    /// Canonical lowercase HTML5 string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Hidden => "hidden",
            Self::Showing => "showing",
        }
    }
}

/// An HTML5 `<track>` / `TextTrack` attachable to [`crate::MediaController`].
#[derive(Clone, Debug, PartialEq)]
pub struct TextTrack {
    pub kind: TextTrackKind,
    pub label: String,
    pub language: String,
    pub mode: TextTrackMode,
    pub cues: Vec<WebVttCue>,
}

impl TextTrack {
    /// Constructs a [`TextTrack`] from explicit metadata and cues.
    pub fn new(
        kind: TextTrackKind,
        label: impl Into<String>,
        language: impl Into<String>,
        mode: TextTrackMode,
        cues: Vec<WebVttCue>,
    ) -> Self {
        Self {
            kind,
            label: label.into(),
            language: language.into(),
            mode,
            cues,
        }
    }

    /// Parses a WebVTT document and constructs a [`TextTrack`] with its cues.
    pub fn from_webvtt(
        kind: TextTrackKind,
        label: impl Into<String>,
        language: impl Into<String>,
        mode: TextTrackMode,
        vtt_input: &str,
    ) -> Result<Self> {
        let parsed = parse_webvtt(vtt_input)?;
        Ok(Self::new(kind, label, language, mode, parsed.cues))
    }

    /// Returns active cues at `time_secs` when the track is not `Disabled`.
    pub fn active_cues_at(&self, time_secs: f64) -> Vec<&WebVttCue> {
        if self.mode == TextTrackMode::Disabled || !time_secs.is_finite() {
            return Vec::new();
        }
        self.cues
            .iter()
            .filter(|cue| cue.is_active_at(time_secs))
            .collect()
    }
}

/// Parses a W3C WebVTT document into a [`WebVttTrack`].
///
/// Handles:
/// - Optional leading UTF-8 BOM (`\u{FEFF}`).
/// - `\r\n`, `\r`, and `\n` line endings.
/// - Mandatory `WEBVTT` signature (followed by EOF, space, tab, or newline)
///   plus optional header text/metadata lines.
/// - `NOTE`, `STYLE`, and `REGION` blocks (skipped cleanly).
/// - Optional cue identifiers, `HH:MM:SS.mmm` and `MM:SS.mmm` timestamps,
///   cue settings, and multi-line cue payloads.
///
/// Returns [`ErrorKind::TooLarge`] if `input.len() > MAX_VTT_BYTES` or the
/// cue count exceeds [`MAX_VTT_CUES`], and [`ErrorKind::BadMedia`] if the
/// mandatory `WEBVTT` header is missing or malformed.
pub fn parse_webvtt(input: &str) -> Result<WebVttTrack> {
    if input.len() > MAX_VTT_BYTES {
        return Err(Error::new(ErrorKind::TooLarge));
    }

    let body = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut cursor = LineCursor::new(body);

    let Some(first_line) = cursor.next() else {
        return Err(Error::new(ErrorKind::BadMedia));
    };

    // Mandatory `WEBVTT` signature followed by EOF, space, or horizontal tab.
    let Some(after_sig) = first_line.strip_prefix("WEBVTT") else {
        return Err(Error::new(ErrorKind::BadMedia));
    };
    if !after_sig.is_empty() && !after_sig.starts_with(' ') && !after_sig.starts_with('\t') {
        return Err(Error::new(ErrorKind::BadMedia));
    }

    // Consume optional header metadata lines up to the first blank line
    // (or immediately begin parsing a cue if a line contains `-->`).
    while let Some(line) = cursor.next() {
        if line.is_empty() {
            break;
        }
        if line.contains("-->") {
            cursor.push_back(line);
            break;
        }
    }

    let mut cues: Vec<WebVttCue> = Vec::new();

    while let Some(first) = cursor.next() {
        if first.is_empty() {
            continue;
        }

        // Skip NOTE, STYLE, and REGION blocks up to the next blank line.
        if is_keyword_block(first, "NOTE")
            || is_keyword_block(first, "STYLE")
            || is_keyword_block(first, "REGION")
        {
            skip_until_blank_line(&mut cursor);
            continue;
        }

        let (cue_id, timing_line) = if first.contains("-->") {
            (None, first)
        } else {
            let Some(second) = cursor.next() else {
                break;
            };
            if second.is_empty() {
                continue;
            }
            if second.contains("-->") {
                (Some(first), second)
            } else {
                // Unknown/malformed block without a timing line; skip until blank line.
                skip_until_blank_line(&mut cursor);
                continue;
            }
        };

        let Some((start_secs, end_secs, settings)) = parse_timing_and_settings(timing_line) else {
            // Per W3C WebVTT §6.1, discard cues with malformed timings and
            // continue parsing subsequent cues.
            skip_cue_payload(&mut cursor);
            continue;
        };

        if cues.len() >= MAX_VTT_CUES {
            return Err(Error::new(ErrorKind::TooLarge));
        }

        let text = collect_cue_payload(&mut cursor)?;
        let id = match cue_id {
            Some(raw_id) => Some(sanitize_nuls(raw_id)?),
            None => None,
        };

        if cues.try_reserve(1).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        cues.push(WebVttCue {
            id,
            start_secs,
            end_secs,
            text,
            settings,
        });
    }

    Ok(WebVttTrack { cues })
}

/// Parses a single W3C WebVTT timestamp (`MM:SS.mmm` or `HH:MM:SS.mmm`) into
/// seconds.
///
/// Validates:
/// - `HH` (when present) has at least 2 ASCII digits (up to 9 digits).
/// - `MM` has exactly 2 ASCII digits and `< 60`.
/// - `SS` has exactly 2 ASCII digits and `< 60`.
/// - `mmm` has exactly 3 ASCII digits.
pub fn parse_timestamp(input: &str) -> Option<f64> {
    if input.is_empty() || input.len() > 32 {
        return None;
    }

    let (hms_part, ms_part) = input.split_once('.')?;
    if ms_part.len() != 3 || !ms_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms = parse_ascii_u64(ms_part)?;

    let mut parts = hms_part.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    let third = parts.next();
    if parts.next().is_some() {
        return None;
    }

    let (hours, minutes, seconds) = match third {
        None => {
            // MM:SS.mmm
            if first.len() != 2 || second.len() != 2 {
                return None;
            }
            let mm = parse_ascii_u64(first)?;
            let ss = parse_ascii_u64(second)?;
            (0u64, mm, ss)
        }
        Some(ss_str) => {
            // HH:MM:SS.mmm (hours >= 2 digits)
            if first.len() < 2 || first.len() > 9 || second.len() != 2 || ss_str.len() != 2 {
                return None;
            }
            let hh = parse_ascii_u64(first)?;
            let mm = parse_ascii_u64(second)?;
            let ss = parse_ascii_u64(ss_str)?;
            (hh, mm, ss)
        }
    };

    if minutes >= 60 || seconds >= 60 {
        return None;
    }

    let secs = (hours as f64) * 3600.0
        + (minutes as f64) * 60.0
        + (seconds as f64)
        + (ms as f64) / 1000.0;
    if secs.is_finite() { Some(secs) } else { None }
}

/// Strips WebVTT cue markup tags (`<b>`, `<i>`, `<u>`, `<c.cls>`, `<v Speaker>`,
/// `<00:01.000>`, etc.) and unescapes WebVTT character references (`&amp;`,
/// `&lt;`, `&gt;`, `&nbsp;`, `&lrm;`, `&rlm;`).
pub fn strip_cue_markup(text: &str) -> String {
    let mut out = String::new();
    let _ = out.try_reserve(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find(['<', '&']) {
            None => {
                out.push_str(rest);
                break;
            }
            Some(pos) => {
                out.push_str(&rest[..pos]);
                rest = &rest[pos..];
                if rest.starts_with('<') {
                    match rest.find('>') {
                        Some(end) => rest = &rest[end + 1..],
                        None => break,
                    }
                } else if let Some(after) = rest.strip_prefix("&amp;") {
                    out.push('&');
                    rest = after;
                } else if let Some(after) = rest.strip_prefix("&lt;") {
                    out.push('<');
                    rest = after;
                } else if let Some(after) = rest.strip_prefix("&gt;") {
                    out.push('>');
                    rest = after;
                } else if let Some(after) = rest.strip_prefix("&nbsp;") {
                    out.push('\u{00A0}');
                    rest = after;
                } else if let Some(after) = rest.strip_prefix("&lrm;") {
                    out.push('\u{200E}');
                    rest = after;
                } else if let Some(after) = rest.strip_prefix("&rlm;") {
                    out.push('\u{200F}');
                    rest = after;
                } else {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        }
    }
    out
}

/// Zero-copy line iterator normalizing `\r\n`, `\r`, and `\n` with 1-line pushback.
struct LineCursor<'a> {
    rest: &'a str,
    done: bool,
    pushed: Option<&'a str>,
}

impl<'a> LineCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            rest: input,
            done: false,
            pushed: None,
        }
    }

    fn push_back(&mut self, line: &'a str) {
        self.pushed = Some(line);
    }

    fn next(&mut self) -> Option<&'a str> {
        if let Some(line) = self.pushed.take() {
            return Some(line);
        }
        if self.done {
            return None;
        }
        if self.rest.is_empty() {
            self.done = true;
            return None;
        }

        let bytes = self.rest.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    let line = &self.rest[..i];
                    self.rest = &self.rest[i + 1..];
                    return Some(line);
                }
                b'\r' => {
                    let line = &self.rest[..i];
                    let skip = if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                        2
                    } else {
                        1
                    };
                    self.rest = &self.rest[i + skip..];
                    return Some(line);
                }
                _ => i += 1,
            }
        }

        let line = self.rest;
        self.rest = "";
        self.done = true;
        Some(line)
    }
}

fn is_keyword_block(line: &str, keyword: &str) -> bool {
    match line.strip_prefix(keyword) {
        Some(rest) => rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t'),
        None => false,
    }
}

fn skip_until_blank_line(cursor: &mut LineCursor<'_>) {
    while let Some(line) = cursor.next() {
        if line.is_empty() {
            break;
        }
    }
}

fn skip_cue_payload(cursor: &mut LineCursor<'_>) {
    while let Some(line) = cursor.next() {
        if line.is_empty() {
            break;
        }
        if line.contains("-->") {
            cursor.push_back(line);
            break;
        }
    }
}

fn collect_cue_payload(cursor: &mut LineCursor<'_>) -> Result<String> {
    let mut payload = String::new();
    let mut first = true;
    while let Some(line) = cursor.next() {
        if line.is_empty() {
            break;
        }
        if line.contains("-->") {
            cursor.push_back(line);
            break;
        }
        let extra = line.len().saturating_add(usize::from(!first));
        if payload.try_reserve(extra).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        if !first {
            payload.push('\n');
        }
        first = false;
        append_sanitized_nuls(&mut payload, line)?;
    }
    Ok(payload)
}

fn sanitize_nuls(input: &str) -> Result<String> {
    let mut out = String::new();
    if out.try_reserve(input.len()).is_err() {
        return Err(Error::new(ErrorKind::OutOfMemory));
    }
    append_sanitized_nuls(&mut out, input)?;
    Ok(out)
}

fn append_sanitized_nuls(dst: &mut String, input: &str) -> Result<()> {
    if !input.contains('\0') {
        if dst.try_reserve(input.len()).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        dst.push_str(input);
        return Ok(());
    }
    for part in input.split('\0') {
        if !part.is_empty() {
            if dst.try_reserve(part.len()).is_err() {
                return Err(Error::new(ErrorKind::OutOfMemory));
            }
            dst.push_str(part);
        }
        if dst.try_reserve(3).is_err() {
            return Err(Error::new(ErrorKind::OutOfMemory));
        }
        dst.push('\u{FFFD}');
    }
    // Remove the trailing replacement char pushed after the last segment.
    let _ = dst.pop();
    Ok(())
}

fn trim_vtt_ws(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn parse_timing_and_settings(line: &str) -> Option<(f64, f64, WebVttSettings)> {
    let (left, right) = line.split_once("-->")?;
    let start_str = trim_vtt_ws(left);
    let start_secs = parse_timestamp(start_str)?;

    let right_trimmed = right.trim_start_matches([' ', '\t']);
    let (end_str, settings_str) = match right_trimmed.find([' ', '\t']) {
        Some(idx) => (&right_trimmed[..idx], &right_trimmed[idx + 1..]),
        None => (right_trimmed, ""),
    };
    let end_secs = parse_timestamp(end_str)?;
    if end_secs < start_secs {
        return None;
    }

    let settings = parse_cue_settings(settings_str);
    Some((start_secs, end_secs, settings))
}

fn parse_cue_settings(input: &str) -> WebVttSettings {
    let mut settings = WebVttSettings::default();
    for token in input.split([' ', '\t']) {
        if token.is_empty() {
            continue;
        }
        let Some((name, value)) = token.split_once(':') else {
            continue;
        };
        if name.is_empty() || value.is_empty() {
            continue;
        }
        match name {
            "vertical" => match value {
                "rl" => settings.vertical = WritingDirection::VerticalRl,
                "lr" => settings.vertical = WritingDirection::VerticalLr,
                _ => {}
            },
            "line" => {
                let (num_part, align_opt) = match value.split_once(',') {
                    Some((a, b)) => (a, Some(b)),
                    None => (value, None),
                };
                if let Some(align) = align_opt
                    && !matches!(align, "start" | "center" | "end")
                {
                    continue;
                }
                if let Some(pct) = parse_vtt_percentage(num_part) {
                    settings.line = CueLine::Percentage(pct);
                } else if let Some(line_num) = parse_vtt_number(num_part) {
                    settings.line = CueLine::LineNumber(line_num);
                }
            }
            "position" => {
                let (pos_part, align_opt) = match value.split_once(',') {
                    Some((a, b)) => (a, Some(b)),
                    None => (value, None),
                };
                if let Some(align) = align_opt
                    && !matches!(align, "line-left" | "center" | "line-right")
                {
                    continue;
                }
                if let Some(pct) = parse_vtt_percentage(pos_part) {
                    settings.position = Some(pct);
                }
            }
            "size" => {
                if let Some(pct) = parse_vtt_percentage(value) {
                    settings.size = pct;
                }
            }
            "align" => match value {
                "start" => settings.align = CueAlign::Start,
                "center" | "middle" => settings.align = CueAlign::Center,
                "end" => settings.align = CueAlign::End,
                "left" => settings.align = CueAlign::Left,
                "right" => settings.align = CueAlign::Right,
                _ => {}
            },
            "region" => {
                if !value.is_empty() && value.len() <= 256 {
                    settings.region = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    settings
}

fn parse_ascii_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut acc: u64 = 0;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(acc)
}

fn parse_vtt_percentage(s: &str) -> Option<f64> {
    let raw = s.strip_suffix('%')?;
    if raw.is_empty() || raw.starts_with('-') || raw.starts_with('+') {
        return None;
    }
    let val = parse_vtt_number(raw)?;
    if (0.0..=100.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

fn parse_vtt_number(s: &str) -> Option<f64> {
    if s.is_empty() || s.len() > 32 {
        return None;
    }
    let rest = s.strip_prefix('-').unwrap_or(s);
    if rest.is_empty() {
        return None;
    }
    let mut seen_dot = false;
    let mut seen_digit = false;
    for b in rest.bytes() {
        if b.is_ascii_digit() {
            seen_digit = true;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return None;
        }
    }
    if !seen_digit || rest.starts_with('.') || rest.ends_with('.') {
        return None;
    }
    let val: f64 = s.parse().ok()?;
    if val.is_finite() { Some(val) } else { None }
}
