//! Dependency-free atomic file persistence helpers and bounded binary I/O.
//!
//! Used by [`crate::cookies::CookieJar`], [`crate::cache::HttpCache`], and
//! [`crate::blocker::DomainBlocklist`] to persist and reload profile state
//! safely without third-party crates, panics, or unbounded allocations.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Monotonic counter used to guarantee unique temporary filenames across threads.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Chunk size for incremental reads so corrupt length prefixes never trigger huge reservations.
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Errors returned when saving or loading persisted profile files.
#[derive(Debug)]
pub enum PersistError {
    /// Underlying filesystem or I/O error.
    Io(io::Error),
    /// File magic bytes did not match the expected format signature.
    InvalidMagic,
    /// Format version byte is not supported by this reader.
    UnsupportedVersion(u8),
    /// File exceeded the configured maximum byte limit.
    FileTooLarge { size: u64, max: u64 },
    /// File ended unexpectedly before all required bytes were read.
    UnexpectedEof,
    /// File failed structural, checksum, UTF-8, or domain-invariant validation.
    CorruptData(&'static str),
    /// Memory reservation failed while loading persisted data.
    AllocationFailed,
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "persistence I/O error: {err}"),
            Self::InvalidMagic => f.write_str("invalid persisted file magic header"),
            Self::UnsupportedVersion(v) => {
                write!(f, "unsupported persisted format version: {v}")
            }
            Self::FileTooLarge { size, max } => {
                write!(f, "persisted file size {size} exceeds cap of {max} bytes")
            }
            Self::UnexpectedEof => f.write_str("unexpected end of persisted file"),
            Self::CorruptData(reason) => write!(f, "corrupt persisted data: {reason}"),
            Self::AllocationFailed => f.write_str("memory allocation failed during load"),
        }
    }
}

impl std::error::Error for PersistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for PersistError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Compile-time IEEE 802.3 CRC32 lookup table (polynomial `0xEDB88320`).
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Incremental IEEE 802.3 CRC32 checksum computer.
#[derive(Debug, Clone)]
pub(crate) struct Crc32 {
    state: u32,
}

impl Crc32 {
    pub(crate) const fn new() -> Self {
        Self { state: 0xFFFF_FFFF }
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        let mut crc = self.state;
        for &b in bytes {
            let idx = ((crc ^ u32::from(b)) & 0xFF) as usize;
            crc = (crc >> 8) ^ CRC32_TABLE[idx];
        }
        self.state = crc;
    }

    pub(crate) const fn finalize(&self) -> u32 {
        !self.state
    }
}

/// Streaming little-endian binary writer that computes a running CRC32 checksum.
pub(crate) struct HashingWriter<W: Write> {
    inner: W,
    crc: Crc32,
}

impl<W: Write> HashingWriter<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            crc: Crc32::new(),
        }
    }

    pub(crate) fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), PersistError> {
        self.inner.write_all(bytes)?;
        self.crc.update(bytes);
        Ok(())
    }

    pub(crate) fn write_u8(&mut self, v: u8) -> Result<(), PersistError> {
        self.write_bytes(&[v])
    }

    pub(crate) fn write_u16(&mut self, v: u16) -> Result<(), PersistError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_u32(&mut self, v: u32) -> Result<(), PersistError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_u64(&mut self, v: u64) -> Result<(), PersistError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_i64(&mut self, v: i64) -> Result<(), PersistError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_len_bytes(&mut self, bytes: &[u8]) -> Result<(), PersistError> {
        let len = u32::try_from(bytes.len())
            .map_err(|_| PersistError::CorruptData("field exceeds u32 length"))?;
        self.write_u32(len)?;
        self.write_bytes(bytes)
    }

    pub(crate) fn write_len_str(&mut self, s: &str) -> Result<(), PersistError> {
        self.write_len_bytes(s.as_bytes())
    }

    pub(crate) fn write_opt_str(&mut self, s: Option<&str>) -> Result<(), PersistError> {
        match s {
            Some(val) => {
                self.write_u8(1)?;
                self.write_len_str(val)
            }
            None => self.write_u8(0),
        }
    }

    /// Writes the 4-byte little-endian CRC32 trailer and flushes the inner writer.
    pub(crate) fn finish_with_crc(mut self) -> Result<W, PersistError> {
        let crc = self.crc.finalize();
        self.inner.write_all(&crc.to_le_bytes())?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

/// Streaming little-endian binary reader with strict size caps, `try_reserve`
/// allocation guards, and running CRC32 verification.
pub(crate) struct HashingReader<R: Read> {
    inner: R,
    crc: Crc32,
    bytes_read: u64,
    max_file_bytes: u64,
    known_len: Option<u64>,
}

impl<R: Read> HashingReader<R> {
    pub(crate) fn new(inner: R, max_file_bytes: u64, known_len: Option<u64>) -> Self {
        Self {
            inner,
            crc: Crc32::new(),
            bytes_read: 0,
            max_file_bytes,
            known_len,
        }
    }

    fn check_can_read(&self, n: u64) -> Result<(), PersistError> {
        let next = self
            .bytes_read
            .checked_add(n)
            .ok_or(PersistError::FileTooLarge {
                size: u64::MAX,
                max: self.max_file_bytes,
            })?;
        if next > self.max_file_bytes {
            return Err(PersistError::FileTooLarge {
                size: next,
                max: self.max_file_bytes,
            });
        }
        if let Some(total) = self.known_len
            && next > total
        {
            return Err(PersistError::UnexpectedEof);
        }
        Ok(())
    }

    pub(crate) fn read_exact_buf(&mut self, buf: &mut [u8]) -> Result<(), PersistError> {
        self.check_can_read(buf.len() as u64)?;
        let mut filled = 0usize;
        while filled < buf.len() {
            match self.inner.read(&mut buf[filled..]) {
                Ok(0) => return Err(PersistError::UnexpectedEof),
                Ok(n) => {
                    filled += n;
                    self.bytes_read = self.bytes_read.saturating_add(n as u64);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(PersistError::Io(err)),
            }
        }
        self.crc.update(buf);
        Ok(())
    }

    /// Reads and validates an 8-byte header: 4-byte magic, 1-byte version, 3 zero reserved bytes.
    pub(crate) fn read_header(
        &mut self,
        expected_magic: &[u8; 4],
        expected_version: u8,
    ) -> Result<(), PersistError> {
        let mut magic = [0u8; 4];
        self.read_exact_buf(&mut magic)?;
        if &magic != expected_magic {
            return Err(PersistError::InvalidMagic);
        }
        let version = self.read_u8()?;
        if version != expected_version {
            return Err(PersistError::UnsupportedVersion(version));
        }
        let mut reserved = [0u8; 3];
        self.read_exact_buf(&mut reserved)?;
        if reserved != [0, 0, 0] {
            return Err(PersistError::CorruptData("non-zero reserved header bytes"));
        }
        Ok(())
    }

    pub(crate) fn read_u8(&mut self) -> Result<u8, PersistError> {
        let mut b = [0u8; 1];
        self.read_exact_buf(&mut b)?;
        Ok(b[0])
    }

    pub(crate) fn read_u16(&mut self) -> Result<u16, PersistError> {
        let mut b = [0u8; 2];
        self.read_exact_buf(&mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    pub(crate) fn read_u32(&mut self) -> Result<u32, PersistError> {
        let mut b = [0u8; 4];
        self.read_exact_buf(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    pub(crate) fn read_u64(&mut self) -> Result<u64, PersistError> {
        let mut b = [0u8; 8];
        self.read_exact_buf(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    pub(crate) fn read_i64(&mut self) -> Result<i64, PersistError> {
        let mut b = [0u8; 8];
        self.read_exact_buf(&mut b)?;
        Ok(i64::from_le_bytes(b))
    }

    pub(crate) fn read_bool_byte(&mut self) -> Result<bool, PersistError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(PersistError::CorruptData("invalid boolean tag")),
        }
    }

    /// Reads `len` raw bytes incrementally using `try_reserve` to prevent allocation bombs.
    pub(crate) fn read_raw_bytes_exact(&mut self, len: usize) -> Result<Vec<u8>, PersistError> {
        self.check_can_read(len as u64)?;
        let mut out = Vec::new();
        let initial = len.min(STREAM_CHUNK_BYTES);
        out.try_reserve(initial)
            .map_err(|_| PersistError::AllocationFailed)?;

        let mut remaining = len;
        let mut chunk = [0u8; 8192];
        while remaining > 0 {
            let take = remaining.min(chunk.len());
            self.read_exact_buf(&mut chunk[..take])?;
            out.try_reserve(take)
                .map_err(|_| PersistError::AllocationFailed)?;
            out.extend_from_slice(&chunk[..take]);
            remaining -= take;
        }
        Ok(out)
    }

    /// Skips `len` bytes while feeding them into the CRC32 without heap allocation.
    pub(crate) fn skip_raw_bytes(&mut self, len: usize) -> Result<(), PersistError> {
        self.check_can_read(len as u64)?;
        let mut remaining = len;
        let mut scratch = [0u8; 8192];
        while remaining > 0 {
            let take = remaining.min(scratch.len());
            self.read_exact_buf(&mut scratch[..take])?;
            remaining -= take;
        }
        Ok(())
    }

    pub(crate) fn read_bytes_capped(
        &mut self,
        max_len: usize,
        label: &'static str,
    ) -> Result<Vec<u8>, PersistError> {
        let len_u32 = self.read_u32()?;
        let len = usize::try_from(len_u32).map_err(|_| PersistError::CorruptData(label))?;
        if len > max_len {
            return Err(PersistError::CorruptData(label));
        }
        self.read_raw_bytes_exact(len)
    }

    pub(crate) fn read_str_capped(
        &mut self,
        max_len: usize,
        label: &'static str,
    ) -> Result<String, PersistError> {
        let bytes = self.read_bytes_capped(max_len, label)?;
        String::from_utf8(bytes).map_err(|_| PersistError::CorruptData("invalid UTF-8"))
    }

    pub(crate) fn read_opt_str_capped(
        &mut self,
        max_len: usize,
        label: &'static str,
    ) -> Result<Option<String>, PersistError> {
        if self.read_bool_byte()? {
            Ok(Some(self.read_str_capped(max_len, label)?))
        } else {
            Ok(None)
        }
    }

    /// Verifies the trailing 4-byte CRC32 checksum and ensures no trailing bytes remain.
    pub(crate) fn verify_trailing_crc_and_eof(mut self) -> Result<(), PersistError> {
        let expected_crc = self.crc.finalize();
        self.check_can_read(4)?;
        let mut trailer = [0u8; 4];
        let mut filled = 0usize;
        while filled < trailer.len() {
            match self.inner.read(&mut trailer[filled..]) {
                Ok(0) => return Err(PersistError::UnexpectedEof),
                Ok(n) => {
                    filled += n;
                    self.bytes_read = self.bytes_read.saturating_add(n as u64);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(PersistError::Io(err)),
            }
        }
        let stored_crc = u32::from_le_bytes(trailer);
        if stored_crc != expected_crc {
            return Err(PersistError::CorruptData("checksum mismatch"));
        }

        // Confirm exact EOF (reject trailing garbage).
        let mut extra = [0u8; 1];
        loop {
            match self.inner.read(&mut extra) {
                Ok(0) => return Ok(()),
                Ok(_) => return Err(PersistError::CorruptData("trailing bytes after checksum")),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(PersistError::Io(err)),
            }
        }
    }
}

/// Opens a file and validates its reported length against `max_bytes` before reading.
pub(crate) fn open_bounded_file(path: &Path, max_bytes: u64) -> Result<(File, u64), PersistError> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    if size > max_bytes {
        return Err(PersistError::FileTooLarge {
            size,
            max: max_bytes,
        });
    }
    Ok((file, size))
}

/// Reads an entire file into memory with strict `max_bytes` enforcement and `try_reserve`.
pub(crate) fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, PersistError> {
    let (mut file, meta_size) = open_bounded_file(path, max_bytes)?;
    let max_usize = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let initial = usize::try_from(meta_size)
        .unwrap_or(STREAM_CHUNK_BYTES)
        .min(STREAM_CHUNK_BYTES);

    let mut out = Vec::new();
    out.try_reserve(initial)
        .map_err(|_| PersistError::AllocationFailed)?;

    let mut buf = [0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let next_len = out.len().saturating_add(n);
                if next_len > max_usize || (next_len as u64) > max_bytes {
                    return Err(PersistError::FileTooLarge {
                        size: next_len as u64,
                        max: max_bytes,
                    });
                }
                out.try_reserve(n)
                    .map_err(|_| PersistError::AllocationFailed)?;
                out.extend_from_slice(&buf[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(PersistError::Io(err)),
        }
    }
    Ok(out)
}

/// Atomically writes `path` by writing and syncing a sibling temporary file,
/// closing the handle, and renaming it over `path`.
pub(crate) fn atomic_write_with<F>(path: &Path, write_fn: F) -> Result<(), PersistError>
where
    F: FnOnce(&mut File) -> Result<(), PersistError>,
{
    let file_name = path.file_name().ok_or_else(|| {
        PersistError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination path has no file name",
        ))
    })?;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let pid = std::process::id();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = file_name.to_os_string();
    tmp_name.push(format!(".{pid}.{seq}.tmp"));
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    let write_res = (|| -> Result<(), PersistError> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        write_fn(&mut file)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    // `file` is dropped/closed above before rename (required on Windows).
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(PersistError::Io(err));
    }

    Ok(())
}
