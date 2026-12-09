//! Pure-Rust HTML5 `HTMLMediaElement.canPlayType()` MIME and `codecs="..."`
//! capability query aligned with Windows Media Foundation's native codecs.

/// Result of querying whether a MIME type (and optional `codecs` parameter) can
/// be played, matching HTML5 `CanPlayTypeResult`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanPlay {
    /// Cannot play the specified media type (`""`).
    No,
    /// Container is recognized, but codec support cannot be guaranteed without
    /// explicit codec parameters (`"maybe"`).
    Maybe,
    /// Container and every specified codec are natively supported (`"probably"`).
    Probably,
}

impl CanPlay {
    /// Returns the exact HTML5 string representation (`""`, `"maybe"`, or `"probably"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::No => "",
            Self::Maybe => "maybe",
            Self::Probably => "probably",
        }
    }
}

const MAX_MIME_LEN: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Container {
    Mp4Video,
    Mp4Audio,
    QuickTime,
    ThreeGppVideo,
    ThreeGppAudio,
    MpegAudio,
    AacAudio,
    WavAudio,
    FlacAudio,
    WebmVideo,
    WebmAudio,
    AviVideo,
    AsfVideo,
    WmaAudio,
}

/// Evaluates whether Windows Media Foundation natively supports the given HTML5
/// MIME type string (with optional `; codecs="..."` parameters).
pub fn can_play_type(mime: &str) -> CanPlay {
    if mime.len() > MAX_MIME_LEN {
        return CanPlay::No;
    }
    let trimmed = trim_http_ws(mime);
    if trimmed.is_empty() {
        return CanPlay::No;
    }

    let (essence, rest) = match trimmed.find(';') {
        Some(idx) => (&trimmed[..idx], Some(&trimmed[idx + 1..])),
        None => (trimmed, None),
    };
    let essence = trim_http_ws(essence);
    let Some((major, minor)) = parse_mime_essence(essence) else {
        return CanPlay::No;
    };

    let Some(container) = classify_container(major, minor) else {
        return CanPlay::No;
    };

    let codecs_param = match rest {
        Some(params) => match parse_parameters(params) {
            Ok(c) => c,
            Err(()) => return CanPlay::No,
        },
        None => None,
    };

    let Some(codecs_str) = codecs_param else {
        return container_without_codecs(container);
    };

    let codecs_trimmed = trim_http_ws(codecs_str);
    if codecs_trimmed.is_empty() {
        return container_without_codecs(container);
    }

    let mut count = 0usize;
    let mut best = CanPlay::Probably;

    for raw_codec in codecs_trimmed.split(',') {
        let codec = trim_http_ws(raw_codec);
        if codec.is_empty() {
            return CanPlay::No;
        }
        count += 1;
        if count > 16 {
            return CanPlay::No;
        }
        match eval_codec(container, codec) {
            CanPlay::No => return CanPlay::No,
            CanPlay::Maybe => best = CanPlay::Maybe,
            CanPlay::Probably => {}
        }
    }

    if count == 0 {
        container_without_codecs(container)
    } else {
        best
    }
}

fn trim_http_ws(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C'))
}

fn is_http_token_byte(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'\''
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b'a'..=b'z'
    )
}

fn is_valid_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_http_token_byte)
}

fn parse_mime_essence(essence: &str) -> Option<(&str, &str)> {
    let slash = essence.find('/')?;
    let major = &essence[..slash];
    let minor = &essence[slash + 1..];
    if minor.contains('/') || !is_valid_token(major) || !is_valid_token(minor) {
        return None;
    }
    Some((major, minor))
}

/// Parses `; key=value` parameters and returns the value of the `codecs`
/// parameter if present, or `Err(())` on malformed parameter syntax.
fn parse_parameters(mut rest: &str) -> Result<Option<&str>, ()> {
    let mut codecs: Option<&str> = None;

    while !rest.is_empty() {
        rest = trim_http_ws(rest);
        if rest.is_empty() {
            break;
        }
        // Reject stray leading semicolons with empty parameter names?
        // Actually RFC 2045 / WHATWG MIME parser skips empty trailing segments
        // only when nothing follows; ignore lone empty segment before next ';'.
        if let Some(after_semi) = rest.strip_prefix(';') {
            rest = after_semi;
            continue;
        }

        // WHATWG MIME Sniffing: a parameter without `=` or with an empty
        // value is skipped (`video/mp4;codecs` is `video/mp4`).
        let eq = match (rest.find('='), rest.find(';')) {
            (Some(eq), Some(semi)) if semi < eq => {
                rest = &rest[semi + 1..];
                continue;
            }
            (Some(eq), _) => eq,
            (None, Some(semi)) => {
                rest = &rest[semi + 1..];
                continue;
            }
            (None, None) => break,
        };
        let name = trim_http_ws(&rest[..eq]);
        if !is_valid_token(name) {
            return Err(());
        }
        let after_eq = trim_http_ws(&rest[eq + 1..]);
        if after_eq.is_empty() {
            break;
        }
        if let Some(next) = after_eq.strip_prefix(';') {
            rest = next;
            continue;
        }

        let (value, next_rest) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let bytes = quoted.as_bytes();
            let mut i = 0usize;
            let mut close = None;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if i + 1 >= bytes.len() {
                        return Err(());
                    }
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    close = Some(i);
                    break;
                }
                if bytes[i] < 0x20 && bytes[i] != b'\t' {
                    return Err(());
                }
                i += 1;
            }
            let close_idx = close.ok_or(())?;
            let val = &quoted[..close_idx];
            let tail = trim_http_ws(&quoted[close_idx + 1..]);
            let next = if tail.is_empty() {
                ""
            } else if let Some(stripped) = tail.strip_prefix(';') {
                stripped
            } else {
                return Err(());
            };
            (val, next)
        } else {
            let (raw_val, next) = match after_eq.find(';') {
                Some(semi) => (&after_eq[..semi], &after_eq[semi + 1..]),
                None => (after_eq, ""),
            };
            let val = trim_http_ws(raw_val);
            if val.is_empty() || val.bytes().any(|b| b < 0x20 || b == b'"') {
                return Err(());
            }
            (val, next)
        };

        if name.eq_ignore_ascii_case("codecs") {
            if codecs.is_some() {
                return Err(());
            }
            codecs = Some(value);
        }

        rest = next_rest;
    }

    Ok(codecs)
}

fn classify_container(major: &str, minor: &str) -> Option<Container> {
    if major.eq_ignore_ascii_case("video") {
        if minor.eq_ignore_ascii_case("mp4") {
            Some(Container::Mp4Video)
        } else if minor.eq_ignore_ascii_case("quicktime") {
            Some(Container::QuickTime)
        } else if minor.eq_ignore_ascii_case("3gpp") {
            Some(Container::ThreeGppVideo)
        } else if minor.eq_ignore_ascii_case("x-msvideo")
            || minor.eq_ignore_ascii_case("avi")
            || minor.eq_ignore_ascii_case("msvideo")
        {
            Some(Container::AviVideo)
        } else if minor.eq_ignore_ascii_case("webm") {
            Some(Container::WebmVideo)
        } else if minor.eq_ignore_ascii_case("x-ms-wmv") || minor.eq_ignore_ascii_case("x-ms-asf") {
            Some(Container::AsfVideo)
        } else {
            None
        }
    } else if major.eq_ignore_ascii_case("audio") {
        if minor.eq_ignore_ascii_case("mp4") || minor.eq_ignore_ascii_case("x-m4a") {
            Some(Container::Mp4Audio)
        } else if minor.eq_ignore_ascii_case("3gpp") {
            Some(Container::ThreeGppAudio)
        } else if minor.eq_ignore_ascii_case("mpeg") || minor.eq_ignore_ascii_case("mp3") {
            Some(Container::MpegAudio)
        } else if minor.eq_ignore_ascii_case("aac") || minor.eq_ignore_ascii_case("aacp") {
            Some(Container::AacAudio)
        } else if minor.eq_ignore_ascii_case("wav")
            || minor.eq_ignore_ascii_case("x-wav")
            || minor.eq_ignore_ascii_case("wave")
            || minor.eq_ignore_ascii_case("vnd.wave")
        {
            Some(Container::WavAudio)
        } else if minor.eq_ignore_ascii_case("flac") || minor.eq_ignore_ascii_case("x-flac") {
            Some(Container::FlacAudio)
        } else if minor.eq_ignore_ascii_case("webm") {
            Some(Container::WebmAudio)
        } else if minor.eq_ignore_ascii_case("x-ms-wma") {
            Some(Container::WmaAudio)
        } else {
            None
        }
    } else {
        None
    }
}

fn container_without_codecs(container: Container) -> CanPlay {
    match container {
        Container::MpegAudio | Container::FlacAudio => CanPlay::Probably,
        Container::Mp4Video
        | Container::Mp4Audio
        | Container::QuickTime
        | Container::ThreeGppVideo
        | Container::ThreeGppAudio
        | Container::AacAudio
        | Container::WavAudio
        | Container::WebmVideo
        | Container::WebmAudio
        | Container::AviVideo
        | Container::AsfVideo
        | Container::WmaAudio => CanPlay::Maybe,
    }
}

fn eval_codec(container: Container, codec: &str) -> CanPlay {
    match container {
        Container::Mp4Video | Container::QuickTime | Container::ThreeGppVideo => {
            if is_h264_codec(codec) || is_mp4_audio_codec(codec) || is_mpeg4_part2_codec(codec) {
                CanPlay::Probably
            } else if is_hevc_codec(codec) {
                // HEVC playback via WMF depends on the HEVC Video Extensions
                // package on Windows, so "maybe" is honest without probing.
                CanPlay::Maybe
            } else {
                CanPlay::No
            }
        }
        Container::Mp4Audio | Container::ThreeGppAudio => {
            if is_mp4_audio_codec(codec) {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::MpegAudio => {
            if codec.eq_ignore_ascii_case("mp3")
                || codec.eq_ignore_ascii_case("mp4a.69")
                || codec.eq_ignore_ascii_case("mp4a.6b")
            {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::AacAudio => {
            if is_aac_codec(codec) {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::WavAudio => {
            // WAVE format tags: 1 = linear PCM, 3 = IEEE float PCM.
            if codec == "1"
                || codec == "3"
                || codec.eq_ignore_ascii_case("pcm")
                || codec.eq_ignore_ascii_case("lpcm")
            {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        // Media Foundation's WebM source (Windows 10 and later, with the
        // Web Media Extensions that come with Windows 11): VP8, VP9, Opus
        // and Vorbis.
        Container::WebmVideo | Container::WebmAudio => {
            let lower = codec.to_ascii_lowercase();
            let video = lower == "vp8"
                || lower == "vp8.0"
                || lower == "vp9"
                || lower.starts_with("vp9.")
                || lower.starts_with("vp09.");
            let audio = lower == "opus" || lower == "vorbis";
            if audio || (video && container == Container::WebmVideo) {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::FlacAudio => {
            if codec.eq_ignore_ascii_case("flac") {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::AviVideo => {
            if is_h264_codec(codec)
                || codec == "1"
                || codec == "3"
                || codec.eq_ignore_ascii_case("dib")
                || codec.eq_ignore_ascii_case("rgb")
                || codec.eq_ignore_ascii_case("mjpg")
                || codec.eq_ignore_ascii_case("mp3")
                || codec.eq_ignore_ascii_case("pcm")
            {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::AsfVideo => {
            if codec.eq_ignore_ascii_case("wmv1")
                || codec.eq_ignore_ascii_case("wmv2")
                || codec.eq_ignore_ascii_case("wmv3")
                || codec.eq_ignore_ascii_case("wvc1")
                || codec.eq_ignore_ascii_case("wma")
                || codec.eq_ignore_ascii_case("wmapro")
                || codec.eq_ignore_ascii_case("mp3")
            {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
        Container::WmaAudio => {
            if codec.eq_ignore_ascii_case("wma")
                || codec.eq_ignore_ascii_case("wmapro")
                || codec.eq_ignore_ascii_case("wmalossless")
            {
                CanPlay::Probably
            } else {
                CanPlay::No
            }
        }
    }
}

/// MPEG-4 Part 2 Visual (`mp4v.20.<profile>`), which Media Foundation's
/// MPEG-4 Part 2 decoder plays (Simple and Advanced Simple profiles).
fn is_mpeg4_part2_codec(codec: &str) -> bool {
    let Some(profile) = strip_prefix_ignore_ascii_case(codec, "mp4v.20.") else {
        return false;
    };
    !profile.is_empty() && profile.len() <= 3 && profile.bytes().all(|b| b.is_ascii_digit())
}

/// Validates RFC 6381 H.264 codec strings such as `avc1.42E01E` or `avc3.640028`.
fn is_h264_codec(codec: &str) -> bool {
    let rest = if let Some(r) = strip_prefix_ignore_ascii_case(codec, "avc1.") {
        r
    } else if let Some(r) = strip_prefix_ignore_ascii_case(codec, "avc3.") {
        r
    } else {
        return false;
    };
    rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates ISO/IEC 14496-15 HEVC codec strings (`hvc1.*`, `hev1.*`).
fn is_hevc_codec(codec: &str) -> bool {
    let rest = if let Some(r) = strip_prefix_ignore_ascii_case(codec, "hvc1.") {
        r
    } else if let Some(r) = strip_prefix_ignore_ascii_case(codec, "hev1.") {
        r
    } else {
        return false;
    };
    !rest.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.')
}

/// Validates AAC codec strings (`mp4a.40.2`, `mp4a.40.5`, `mp4a.40.29`, `mp4a.40`, `mp4a.67`).
fn is_aac_codec(codec: &str) -> bool {
    if codec.eq_ignore_ascii_case("mp4a.40")
        || codec.eq_ignore_ascii_case("mp4a.67")
        || codec.eq_ignore_ascii_case("aac")
    {
        return true;
    }
    if let Some(aot) = strip_prefix_ignore_ascii_case(codec, "mp4a.40.") {
        return matches!(aot, "2" | "5" | "29" | "02" | "05");
    }
    false
}

fn is_mp4_audio_codec(codec: &str) -> bool {
    is_aac_codec(codec)
        || codec.eq_ignore_ascii_case("mp4a.69")
        || codec.eq_ignore_ascii_case("mp4a.6b")
        || codec.eq_ignore_ascii_case("flac")
        || codec.eq_ignore_ascii_case("alac")
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}
