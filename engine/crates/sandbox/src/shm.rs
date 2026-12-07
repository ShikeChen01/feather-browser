//! Brokered anonymous shared memory and zero-copy RGBA framebuffer slots.
//!
//! Content processes run inside an AppContainer + Low-IL + Win32k-lockdown +
//! ACG sandbox and cannot open named kernel objects or write multi-MB surfaces
//! efficiently over synchronous pipes. Instead, the parent broker allocates a
//! pagefile-backed [`SharedMemory`] section (`CreateFileMappingW`), passes a
//! least-privilege inheritable duplicate (`FILE_MAP_READ | FILE_MAP_WRITE` or
//! `FILE_MAP_READ`) via [`crate::SpawnOptions`] and
//! `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, and exchanges tiny 16-byte
//! [`FrameReadyNotice`] messages over [`crate::IpcChannel`].
//!
//! All `unsafe` Win32 calls and raw slice construction stay isolated in
//! `crate::ffi`; this module is 100% safe Rust.

use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{Ordering, fence};

use crate::ffi::{
    FEATHER_SHM_CREATE_FAILED, FEATHER_SHM_DUPLICATE_FAILED, FEATHER_SHM_INVALID_ARG,
    FEATHER_SHM_INVALID_HANDLE, FEATHER_SHM_MAP_FAILED, FEATHER_SHM_SIZE_MISMATCH,
    NativeSharedMemory,
};

/// Hard upper bound for a single [`SharedMemory`] section (64 MiB).
pub const MAX_SHM_BYTES: usize = 64 * 1024 * 1024;

/// Default environment variable passing the primary inherited shared-memory
/// handle numeric value to a sandboxed child process.
pub const ENV_SHM_HANDLE: &str = "FEATHER_SHM_HANDLE";

/// Default environment variable passing the primary inherited shared-memory
/// byte length to a sandboxed child process.
pub const ENV_SHM_SIZE: &str = "FEATHER_SHM_SIZE";

/// Maximum validated framebuffer width or height in pixels (`8192`).
pub const MAX_FRAME_DIMENSION: u32 = 8192;

/// Magic identifier at offset 0 of every [`FrameHeader`] (`"FSHM"`).
pub const FRAME_HEADER_MAGIC: u32 = u32::from_le_bytes(*b"FSHM");

/// Current wire version of [`FrameHeader`].
pub const FRAME_HEADER_VERSION: u32 = 1;

/// Encoded byte length of [`FrameHeader`] (`32` bytes; pixel payload starts at
/// 32-byte aligned offset `32`).
pub const FRAME_HEADER_BYTES: usize = 32;

/// Encoded byte length of [`FrameReadyNotice`] (`16` bytes).
pub const FRAME_READY_NOTICE_BYTES: usize = 16;

/// Tracks currently live OS handles owned by [`SharedMemory`] instances in this
/// process so `from_inherited` can never double-own or double-close a live
/// handle (which would fault under `STRICT_HANDLE_CHECKS_ALWAYS_ON`).
static LIVE_SHM_HANDLES: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Tracks child environment variable names already adopted via
/// [`SharedMemory::from_child_env_named`] in this process so stale handle
/// numbers from the environment are never adopted twice.
static TAKEN_SHM_ENV_VARS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Errors returned by [`SharedMemory`], [`FrameHeader`], and
/// [`SharedFrameSlot`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShmError {
    /// Requested byte length was zero or exceeded [`MAX_SHM_BYTES`].
    InvalidSize { requested: usize, limit: usize },
    /// Attempted to write or escalate a read-only shared-memory mapping.
    ReadOnly,
    /// The raw handle value was invalid (`0`, `u64::MAX`, or rejected by OS).
    InvalidHandle { code: u32 },
    /// The section's mapped size or protection verified by `VirtualQuery` did
    /// not cover the requested byte length.
    SizeMismatch { requested: usize },
    /// This inherited handle or environment variable was already adopted in
    /// this process.
    AlreadyTaken,
    /// A required shared-memory environment variable was missing or invalid.
    MissingEnvVar(String),
    /// `CreateFileMappingW` failed.
    CreateFailed { code: u32 },
    /// `MapViewOfFile` failed (for example `ERROR_ACCESS_DENIED` = 5 when
    /// trying to map a read-only handle as read-write).
    MapFailed { code: u32 },
    /// `DuplicateHandle` failed.
    DuplicateFailed { code: u32 },
    /// Shared framebuffer header or RGBA geometry failed validation.
    InvalidFrame(&'static str),
}

impl fmt::Display for ShmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShmError::InvalidSize { requested, limit } => {
                write!(
                    f,
                    "invalid shared-memory size {requested} (must be 1..={limit} bytes)"
                )
            }
            ShmError::ReadOnly => write!(f, "shared-memory mapping is read-only"),
            ShmError::InvalidHandle { code } => {
                write!(f, "invalid shared-memory handle (Windows error {code})")
            }
            ShmError::SizeMismatch { requested } => write!(
                f,
                "shared-memory section is smaller than requested {requested} bytes or has unexpected protection"
            ),
            ShmError::AlreadyTaken => {
                write!(
                    f,
                    "shared-memory handle was already adopted in this process"
                )
            }
            ShmError::MissingEnvVar(name) => {
                write!(
                    f,
                    "missing or invalid shared-memory environment variable {name}"
                )
            }
            ShmError::CreateFailed { code } => {
                write!(
                    f,
                    "creating shared-memory section failed (Windows error {code})"
                )
            }
            ShmError::MapFailed { code } => {
                write!(
                    f,
                    "mapping shared-memory view failed (Windows error {code})"
                )
            }
            ShmError::DuplicateFailed { code } => {
                write!(
                    f,
                    "duplicating shared-memory handle failed (Windows error {code})"
                )
            }
            ShmError::InvalidFrame(reason) => write!(f, "invalid shared framebuffer: {reason}"),
        }
    }
}

impl std::error::Error for ShmError {}

/// An owned anonymous pagefile-backed Windows shared-memory section and its
/// verified mapped view.
///
/// Dropping [`SharedMemory`] immediately unmaps the view (`UnmapViewOfFile`)
/// and closes the section handle (`CloseHandle`), leaking zero handles and
/// zero virtual address space.
pub struct SharedMemory {
    inner: NativeSharedMemory,
}

impl fmt::Debug for SharedMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedMemory")
            .field("raw_handle", &self.raw_handle())
            .field("len", &self.len())
            .field("read_only", &self.is_read_only())
            .finish()
    }
}

impl SharedMemory {
    /// Creates a new non-inheritable anonymous pagefile-backed shared-memory
    /// section of `size` bytes and maps it read-write in the calling process.
    ///
    /// Rejects `size == 0` and `size > MAX_SHM_BYTES` (64 MiB).
    pub fn create(size: usize) -> Result<Self, ShmError> {
        validate_shm_size(size)?;
        let inner = NativeSharedMemory::create(size).map_err(|e| map_ffi_err(e, size))?;
        register_live_handle(inner.raw_handle());
        Ok(Self { inner })
    }

    /// Adopts and maps an inherited Windows section handle (`raw_handle`) of
    /// `size` bytes inside a child process.
    ///
    /// Maps the section (`FILE_MAP_READ` when `read_only` is `true`, otherwise
    /// `FILE_MAP_READ | FILE_MAP_WRITE`), validates via `VirtualQuery` that
    /// the committed mapped region is at least `size` bytes with matching page
    /// protection, and clears `HANDLE_FLAG_INHERIT`.
    ///
    /// On `Ok`, [`SharedMemory`] takes ownership of `raw_handle` and closes it
    /// on drop. On `Err`, `raw_handle` is NOT closed (and any temporary view
    /// is unmapped). Must be called at most once per inherited handle value.
    pub fn from_inherited(raw_handle: u64, size: usize, read_only: bool) -> Result<Self, ShmError> {
        validate_shm_size(size)?;
        if raw_handle == 0 || raw_handle == u64::MAX || usize::try_from(raw_handle).is_err() {
            return Err(ShmError::InvalidHandle { code: 6 });
        }
        if !try_reserve_live_handle(raw_handle) {
            return Err(ShmError::AlreadyTaken);
        }
        match NativeSharedMemory::open_inherited(raw_handle, size, read_only) {
            Ok(inner) => Ok(Self { inner }),
            Err(err) => {
                release_live_handle(raw_handle);
                Err(map_ffi_err(err, size))
            }
        }
    }

    /// Opens the primary inherited shared-memory section advertised in
    /// [`ENV_SHM_HANDLE`] (`FEATHER_SHM_HANDLE`) and [`ENV_SHM_SIZE`]
    /// (`FEATHER_SHM_SIZE`).
    ///
    /// May succeed at most once per process for the default environment pair.
    pub fn from_child_env(read_only: bool) -> Result<Self, ShmError> {
        Self::from_child_env_named(ENV_SHM_HANDLE, ENV_SHM_SIZE, read_only)
    }

    /// Opens a named inherited shared-memory section advertised in
    /// `handle_var` and `size_var`.
    ///
    /// May succeed at most once per process for any given `handle_var` name.
    pub fn from_child_env_named(
        handle_var: &str,
        size_var: &str,
        read_only: bool,
    ) -> Result<Self, ShmError> {
        let raw_handle = parse_u64_env(handle_var)?;
        let size = parse_usize_env(size_var)?;
        validate_shm_size(size)?;

        let normalized = handle_var.to_ascii_uppercase();
        if !try_reserve_env_var(&normalized) {
            return Err(ShmError::AlreadyTaken);
        }
        match Self::from_inherited(raw_handle, size, read_only) {
            Ok(shm) => Ok(shm),
            Err(err) => {
                release_env_var(&normalized);
                Err(err)
            }
        }
    }

    /// Creates an independent mapping of the same underlying section within
    /// the current process using `DuplicateHandle` (`bInheritHandle = FALSE`).
    ///
    /// A read-only [`SharedMemory`] cannot be duplicated as read-write.
    pub fn duplicate(&self, read_only: bool) -> Result<Self, ShmError> {
        if !read_only && self.is_read_only() {
            return Err(ShmError::ReadOnly);
        }
        let inner = self
            .inner
            .duplicate(read_only)
            .map_err(|e| map_ffi_err(e, self.len()))?;
        register_live_handle(inner.raw_handle());
        Ok(Self { inner })
    }

    /// Byte length of the validated shared-memory mapping.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Always `false` (zero-byte shared-memory sections are rejected).
    pub fn is_empty(&self) -> bool {
        self.inner.len() == 0
    }

    /// Returns `true` if this mapping was opened read-only.
    pub fn is_read_only(&self) -> bool {
        self.inner.is_read_only()
    }

    /// Underlying Windows `HANDLE` numeric value in the current process.
    pub fn raw_handle(&self) -> u64 {
        self.inner.raw_handle()
    }

    /// Immutable byte view of the entire mapped region.
    pub fn as_slice(&self) -> &[u8] {
        self.inner.as_slice()
    }

    /// Mutable byte view of the entire mapped region.
    ///
    /// Returns `Err(ShmError::ReadOnly)` if this mapping is read-only.
    pub fn as_mut_slice(&mut self) -> Result<&mut [u8], ShmError> {
        self.inner.as_mut_slice().ok_or(ShmError::ReadOnly)
    }

    pub(crate) fn native(&self) -> &NativeSharedMemory {
        &self.inner
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // Deregister BEFORE `NativeSharedMemory::drop` calls `CloseHandle` so
        // the OS cannot recycle the handle value into another thread while it
        // is still present in `LIVE_SHM_HANDLES`.
        release_live_handle(self.inner.raw_handle());
    }
}

/// Validated little-endian header placed at offset 0 of a [`SharedFrameSlot`].
///
/// Wire layout (32 bytes, little-endian, naturally aligned, no padding):
/// - `0..4`: `magic` (`"FSHM"` = [`FRAME_HEADER_MAGIC`])
/// - `4..8`: `version` (`1` = [`FRAME_HEADER_VERSION`])
/// - `8..16`: `generation` (`u64` monotonic frame counter)
/// - `16..20`: `width` (`1..=8192` pixels)
/// - `20..24`: `height` (`1..=8192` pixels)
/// - `24..28`: `stride` (row byte stride, `>= width * 4`, multiple of 4)
/// - `28..32`: `byte_len` (exact RGBA pixel payload byte length = `stride * height`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub magic: u32,
    pub version: u32,
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub byte_len: u32,
}

impl FrameHeader {
    /// Builds and validates a tightly packed RGBA8888 header (`stride = width * 4`).
    pub fn new_rgba(width: u32, height: u32, generation: u64) -> Result<Self, ShmError> {
        let stride = width
            .checked_mul(4)
            .ok_or(ShmError::InvalidFrame("width * 4 overflow"))?;
        Self::new_rgba_with_stride(width, height, stride, generation)
    }

    /// Builds and validates an RGBA8888 header with an explicit row byte `stride`.
    pub fn new_rgba_with_stride(
        width: u32,
        height: u32,
        stride: u32,
        generation: u64,
    ) -> Result<Self, ShmError> {
        let byte_len_u64 = (u64::from(stride))
            .checked_mul(u64::from(height))
            .ok_or(ShmError::InvalidFrame("stride * height overflow"))?;
        let byte_len = u32::try_from(byte_len_u64)
            .map_err(|_| ShmError::InvalidFrame("frame byte_len exceeds u32"))?;
        let header = Self {
            magic: FRAME_HEADER_MAGIC,
            version: FRAME_HEADER_VERSION,
            generation,
            width,
            height,
            stride,
            byte_len,
        };
        let max_payload = MAX_SHM_BYTES.saturating_sub(FRAME_HEADER_BYTES);
        header.validate(max_payload)?;
        Ok(header)
    }

    /// Total [`SharedMemory`] byte size needed to hold a [`FrameHeader`] plus a
    /// tightly packed `width × height` RGBA8888 framebuffer.
    pub fn required_shm_bytes(width: u32, height: u32) -> Result<usize, ShmError> {
        let header = Self::new_rgba(width, height, 0)?;
        let total = FRAME_HEADER_BYTES
            .checked_add(header.byte_len as usize)
            .ok_or(ShmError::InvalidFrame("shared-memory size overflow"))?;
        if total > MAX_SHM_BYTES {
            return Err(ShmError::InvalidSize {
                requested: total,
                limit: MAX_SHM_BYTES,
            });
        }
        Ok(total)
    }

    /// Validates every field of `self` against `payload_cap` (the number of
    /// payload bytes available after the 32-byte header).
    pub fn validate(&self, payload_cap: usize) -> Result<(), ShmError> {
        if self.magic != FRAME_HEADER_MAGIC {
            return Err(ShmError::InvalidFrame("bad magic"));
        }
        if self.version != FRAME_HEADER_VERSION {
            return Err(ShmError::InvalidFrame("unsupported header version"));
        }
        if self.width == 0 || self.width > MAX_FRAME_DIMENSION {
            return Err(ShmError::InvalidFrame("width out of range (1..=8192)"));
        }
        if self.height == 0 || self.height > MAX_FRAME_DIMENSION {
            return Err(ShmError::InvalidFrame("height out of range (1..=8192)"));
        }
        let min_stride = self
            .width
            .checked_mul(4)
            .ok_or(ShmError::InvalidFrame("width * 4 overflow"))?;
        if self.stride < min_stride || !self.stride.is_multiple_of(4) {
            return Err(ShmError::InvalidFrame(
                "stride must be >= width * 4 and a multiple of 4",
            ));
        }
        let expected_bytes = u64::from(self.stride)
            .checked_mul(u64::from(self.height))
            .ok_or(ShmError::InvalidFrame("stride * height overflow"))?;
        if u64::from(self.byte_len) != expected_bytes {
            return Err(ShmError::InvalidFrame("byte_len != stride * height"));
        }
        let tight_bytes = u64::from(self.width)
            .checked_mul(u64::from(self.height))
            .and_then(|px| px.checked_mul(4))
            .ok_or(ShmError::InvalidFrame("width * height * 4 overflow"))?;
        if tight_bytes > payload_cap as u64 || expected_bytes > payload_cap as u64 {
            return Err(ShmError::InvalidFrame(
                "frame payload exceeds shared-memory capacity",
            ));
        }
        Ok(())
    }

    /// Encodes `self` into its 32-byte little-endian wire representation.
    pub fn encode(&self) -> [u8; FRAME_HEADER_BYTES] {
        let mut out = [0u8; FRAME_HEADER_BYTES];
        out[0..4].copy_from_slice(&self.magic.to_le_bytes());
        out[4..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..16].copy_from_slice(&self.generation.to_le_bytes());
        out[16..20].copy_from_slice(&self.width.to_le_bytes());
        out[20..24].copy_from_slice(&self.height.to_le_bytes());
        out[24..28].copy_from_slice(&self.stride.to_le_bytes());
        out[28..32].copy_from_slice(&self.byte_len.to_le_bytes());
        out
    }

    /// Decodes a [`FrameHeader`] from the first 32 bytes of `bytes`.
    ///
    /// Callers must still call [`Self::validate`] with the available payload
    /// capacity before trusting geometry fields.
    pub fn decode(bytes: &[u8]) -> Result<Self, ShmError> {
        if bytes.len() < FRAME_HEADER_BYTES {
            return Err(ShmError::InvalidFrame("buffer smaller than FrameHeader"));
        }
        let read_u32 = |offset: usize| -> u32 {
            let mut arr = [0u8; 4];
            arr.copy_from_slice(&bytes[offset..offset + 4]);
            u32::from_le_bytes(arr)
        };
        let mut gen_arr = [0u8; 8];
        gen_arr.copy_from_slice(&bytes[8..16]);
        let header = Self {
            magic: read_u32(0),
            version: read_u32(4),
            generation: u64::from_le_bytes(gen_arr),
            width: read_u32(16),
            height: read_u32(20),
            stride: read_u32(24),
            byte_len: read_u32(28),
        };
        if header.magic != FRAME_HEADER_MAGIC {
            return Err(ShmError::InvalidFrame("bad magic"));
        }
        if header.version != FRAME_HEADER_VERSION {
            return Err(ShmError::InvalidFrame("unsupported header version"));
        }
        Ok(header)
    }
}

/// Compact 16-byte IPC notification sent over [`crate::IpcChannel`] after a
/// content process finishes painting a frame into a [`SharedFrameSlot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameReadyNotice {
    pub generation: u64,
    pub width: u32,
    pub height: u32,
}

impl FrameReadyNotice {
    pub const fn new(generation: u64, width: u32, height: u32) -> Self {
        Self {
            generation,
            width,
            height,
        }
    }

    /// Encodes this notice into exactly 16 little-endian bytes.
    pub fn to_bytes(&self) -> [u8; FRAME_READY_NOTICE_BYTES] {
        let mut out = [0u8; FRAME_READY_NOTICE_BYTES];
        out[0..8].copy_from_slice(&self.generation.to_le_bytes());
        out[8..12].copy_from_slice(&self.width.to_le_bytes());
        out[12..16].copy_from_slice(&self.height.to_le_bytes());
        out
    }

    /// Decodes a 16-byte [`FrameReadyNotice`] received from IPC.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ShmError> {
        if bytes.len() != FRAME_READY_NOTICE_BYTES {
            return Err(ShmError::InvalidFrame(
                "FrameReadyNotice must be exactly 16 bytes",
            ));
        }
        let mut gen_arr = [0u8; 8];
        let mut w_arr = [0u8; 4];
        let mut h_arr = [0u8; 4];
        gen_arr.copy_from_slice(&bytes[0..8]);
        w_arr.copy_from_slice(&bytes[8..12]);
        h_arr.copy_from_slice(&bytes[12..16]);
        Ok(Self {
            generation: u64::from_le_bytes(gen_arr),
            width: u32::from_le_bytes(w_arr),
            height: u32::from_le_bytes(h_arr),
        })
    }
}

/// Zero-copy RGBA8888 framebuffer slot backed by a [`SharedMemory`] section.
///
/// The first 32 bytes store a little-endian [`FrameHeader`] and bytes
/// `32..32 + header.byte_len` hold the RGBA8888 pixel buffer. Both producer
/// (sandboxed content worker) and consumer (parent broker) access the pixel
/// payload directly in place without pipe copies or heap reallocations.
#[derive(Debug)]
pub struct SharedFrameSlot {
    shm: SharedMemory,
}

impl SharedFrameSlot {
    /// Allocates a new [`SharedFrameSlot`] sized to hold tightly packed
    /// RGBA8888 frames up to `max_width × max_height` pixels.
    pub fn create(max_width: u32, max_height: u32) -> Result<Self, ShmError> {
        let total = FrameHeader::required_shm_bytes(max_width, max_height)?;
        let shm = SharedMemory::create(total)?;
        Ok(Self { shm })
    }

    /// Wraps an existing [`SharedMemory`] mapping, verifying it is large
    /// enough to hold at least a [`FrameHeader`].
    pub fn from_shared_memory(shm: SharedMemory) -> Result<Self, ShmError> {
        if shm.len() < FRAME_HEADER_BYTES {
            return Err(ShmError::InvalidFrame(
                "shared memory smaller than FrameHeader",
            ));
        }
        Ok(Self { shm })
    }

    /// Opens an inherited shared-memory handle as a [`SharedFrameSlot`].
    pub fn from_inherited(raw_handle: u64, size: usize, read_only: bool) -> Result<Self, ShmError> {
        if size < FRAME_HEADER_BYTES {
            return Err(ShmError::InvalidFrame(
                "shared memory smaller than FrameHeader",
            ));
        }
        let shm = SharedMemory::from_inherited(raw_handle, size, read_only)?;
        Ok(Self { shm })
    }

    /// Opens the primary inherited child shared-memory slot from
    /// [`ENV_SHM_HANDLE`] and [`ENV_SHM_SIZE`].
    pub fn from_child_env(read_only: bool) -> Result<Self, ShmError> {
        let shm = SharedMemory::from_child_env(read_only)?;
        Self::from_shared_memory(shm)
    }

    /// Opens a named inherited child shared-memory slot from `handle_var` and
    /// `size_var`.
    pub fn from_child_env_named(
        handle_var: &str,
        size_var: &str,
        read_only: bool,
    ) -> Result<Self, ShmError> {
        let shm = SharedMemory::from_child_env_named(handle_var, size_var, read_only)?;
        Self::from_shared_memory(shm)
    }

    /// Borrows the underlying [`SharedMemory`] (for passing into
    /// [`crate::SpawnOptions`]).
    pub fn shared_memory(&self) -> &SharedMemory {
        &self.shm
    }

    /// Mutably borrows the underlying [`SharedMemory`].
    pub fn shared_memory_mut(&mut self) -> &mut SharedMemory {
        &mut self.shm
    }

    /// Consumes this slot and returns its underlying [`SharedMemory`].
    pub fn into_shared_memory(self) -> SharedMemory {
        self.shm
    }

    /// Maximum pixel payload byte capacity after the 32-byte [`FrameHeader`].
    pub fn payload_capacity(&self) -> usize {
        self.shm.len().saturating_sub(FRAME_HEADER_BYTES)
    }

    /// Renders a `width × height` RGBA8888 frame directly into the mapped
    /// shared-memory pixel slice via `render`, writes the validated
    /// [`FrameHeader`], and emits a release fence before returning.
    ///
    /// Zero intermediate buffers and zero copies. Fails with
    /// [`ShmError::ReadOnly`] on read-only mappings and
    /// [`ShmError::InvalidFrame`] if the dimensions exceed `8192` or this
    /// slot's capacity.
    pub fn write_frame_with<F>(
        &mut self,
        width: u32,
        height: u32,
        generation: u64,
        render: F,
    ) -> Result<FrameHeader, ShmError>
    where
        F: FnOnce(&mut [u8]),
    {
        let payload_cap = self.payload_capacity();
        let header = FrameHeader::new_rgba(width, height, generation)?;
        header.validate(payload_cap)?;
        let byte_len = header.byte_len as usize;

        let buf = self.shm.as_mut_slice()?;
        let Some(pixels) = buf.get_mut(FRAME_HEADER_BYTES..FRAME_HEADER_BYTES + byte_len) else {
            return Err(ShmError::InvalidFrame(
                "pixel slice out of shared-memory bounds",
            ));
        };
        render(pixels);

        let encoded = header.encode();
        buf[..FRAME_HEADER_BYTES].copy_from_slice(&encoded);
        fence(Ordering::Release);
        Ok(header)
    }

    /// Copies a tightly packed `width × height` RGBA8888 slice directly into
    /// this shared-memory slot and writes its validated [`FrameHeader`].
    pub fn write_frame(
        &mut self,
        width: u32,
        height: u32,
        generation: u64,
        rgba_pixels: &[u8],
    ) -> Result<FrameHeader, ShmError> {
        let payload_cap = self.payload_capacity();
        let header = FrameHeader::new_rgba(width, height, generation)?;
        header.validate(payload_cap)?;
        if rgba_pixels.len() != header.byte_len as usize {
            return Err(ShmError::InvalidFrame(
                "rgba_pixels length does not match width * height * 4",
            ));
        }
        self.write_frame_with(width, height, generation, |dst| {
            dst.copy_from_slice(rgba_pixels);
        })
    }

    /// Reads and fully validates the [`FrameHeader`] from offset 0 and returns
    /// it alongside a zero-copy immutable slice of the RGBA pixel payload.
    ///
    /// Safe against a compromised writer modifying header bytes: the header is
    /// copied into local stack integers and validated against
    /// [`MAX_FRAME_DIMENSION`] and [`Self::payload_capacity`] before slicing.
    pub fn read_frame(&self) -> Result<(FrameHeader, &[u8]), ShmError> {
        fence(Ordering::Acquire);
        let buf = self.shm.as_slice();
        let header = FrameHeader::decode(buf)?;
        header.validate(self.payload_capacity())?;
        let byte_len = header.byte_len as usize;
        let Some(pixels) = buf.get(FRAME_HEADER_BYTES..FRAME_HEADER_BYTES + byte_len) else {
            return Err(ShmError::InvalidFrame(
                "validated frame payload out of bounds",
            ));
        };
        Ok((header, pixels))
    }
}

fn validate_shm_size(size: usize) -> Result<(), ShmError> {
    if size == 0 || size > MAX_SHM_BYTES {
        return Err(ShmError::InvalidSize {
            requested: size,
            limit: MAX_SHM_BYTES,
        });
    }
    Ok(())
}

fn map_ffi_err((status, code): (i32, u32), requested: usize) -> ShmError {
    match status {
        FEATHER_SHM_INVALID_ARG => ShmError::InvalidSize {
            requested,
            limit: MAX_SHM_BYTES,
        },
        FEATHER_SHM_INVALID_HANDLE => ShmError::InvalidHandle { code },
        FEATHER_SHM_CREATE_FAILED => ShmError::CreateFailed { code },
        FEATHER_SHM_MAP_FAILED => ShmError::MapFailed { code },
        FEATHER_SHM_SIZE_MISMATCH => ShmError::SizeMismatch { requested },
        FEATHER_SHM_DUPLICATE_FAILED => ShmError::DuplicateFailed { code },
        _ => ShmError::MapFailed { code },
    }
}

fn register_live_handle(handle: u64) {
    let mut guard = LIVE_SHM_HANDLES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !guard.contains(&handle) {
        guard.push(handle);
    }
}

fn try_reserve_live_handle(handle: u64) -> bool {
    let mut guard = LIVE_SHM_HANDLES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if guard.contains(&handle) {
        return false;
    }
    guard.push(handle);
    true
}

fn release_live_handle(handle: u64) {
    let mut guard = LIVE_SHM_HANDLES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(pos) = guard.iter().position(|&h| h == handle) {
        guard.swap_remove(pos);
    }
}

fn try_reserve_env_var(name: &str) -> bool {
    let mut guard = TAKEN_SHM_ENV_VARS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if guard.iter().any(|v| v == name) {
        return false;
    }
    guard.push(name.to_string());
    true
}

fn release_env_var(name: &str) {
    let mut guard = TAKEN_SHM_ENV_VARS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(pos) = guard.iter().position(|v| v == name) {
        guard.swap_remove(pos);
    }
}

fn parse_u64_env(name: &str) -> Result<u64, ShmError> {
    let raw = std::env::var(name).map_err(|_| ShmError::MissingEnvVar(name.to_string()))?;
    let val = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| ShmError::MissingEnvVar(name.to_string()))?;
    if val == 0 || val == u64::MAX {
        return Err(ShmError::MissingEnvVar(name.to_string()));
    }
    Ok(val)
}

fn parse_usize_env(name: &str) -> Result<usize, ShmError> {
    let raw = std::env::var(name).map_err(|_| ShmError::MissingEnvVar(name.to_string()))?;
    let val = raw
        .trim()
        .parse::<usize>()
        .map_err(|_| ShmError::MissingEnvVar(name.to_string()))?;
    if val == 0 {
        return Err(ShmError::MissingEnvVar(name.to_string()));
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ERROR_ACCESS_DENIED;
    use crate::ffi;

    #[test]
    fn create_rejects_zero_and_oversized_sections() {
        assert_eq!(
            SharedMemory::create(0).err(),
            Some(ShmError::InvalidSize {
                requested: 0,
                limit: MAX_SHM_BYTES,
            })
        );
        assert_eq!(
            SharedMemory::create(MAX_SHM_BYTES + 1).err(),
            Some(ShmError::InvalidSize {
                requested: MAX_SHM_BYTES + 1,
                limit: MAX_SHM_BYTES,
            })
        );
        assert_eq!(
            SharedMemory::create(usize::MAX).err(),
            Some(ShmError::InvalidSize {
                requested: usize::MAX,
                limit: MAX_SHM_BYTES,
            })
        );
    }

    #[test]
    fn create_read_write_and_readonly_duplicate_rejects_writes() {
        let mut rw = SharedMemory::create(4096).expect("create 4 KiB shm");
        assert_eq!(rw.len(), 4096);
        assert!(!rw.is_empty());
        assert!(!rw.is_read_only());
        assert_ne!(rw.raw_handle(), 0);

        let payload = b"zero-copy feather framebuffer";
        rw.as_mut_slice().expect("rw slice")[..payload.len()].copy_from_slice(payload);

        let mut ro = rw.duplicate(true).expect("duplicate read-only");
        assert_eq!(ro.len(), 4096);
        assert!(ro.is_read_only());
        assert_ne!(ro.raw_handle(), rw.raw_handle());
        assert_eq!(&ro.as_slice()[..payload.len()], payload);
        assert_eq!(ro.as_mut_slice().err(), Some(ShmError::ReadOnly));
        assert_eq!(ro.duplicate(false).err(), Some(ShmError::ReadOnly));

        // Subsequent writes to `rw` are immediately visible through `ro` (same backing pages).
        rw.as_mut_slice().expect("rw slice")[128] = 0xCC;
        assert_eq!(ro.as_slice()[128], 0xCC);
    }

    #[test]
    fn from_inherited_validates_size_handle_and_readonly_rights() {
        assert_eq!(
            SharedMemory::from_inherited(0, 4096, true).err(),
            Some(ShmError::InvalidHandle { code: 6 })
        );
        assert_eq!(
            SharedMemory::from_inherited(u64::MAX, 4096, true).err(),
            Some(ShmError::InvalidHandle { code: 6 })
        );
        assert_eq!(
            SharedMemory::from_inherited(4, 0, true).err(),
            Some(ShmError::InvalidSize {
                requested: 0,
                limit: MAX_SHM_BYTES,
            })
        );
        assert_eq!(
            SharedMemory::from_inherited(4, MAX_SHM_BYTES + 1, true).err(),
            Some(ShmError::InvalidSize {
                requested: MAX_SHM_BYTES + 1,
                limit: MAX_SHM_BYTES,
            })
        );

        let mut owner = SharedMemory::create(4096).expect("create 4 KiB shm");
        owner.as_mut_slice().expect("rw")[..8].copy_from_slice(b"FEATHER!");

        // Adopting a handle already owned in this process is rejected cleanly.
        assert_eq!(
            SharedMemory::from_inherited(owner.raw_handle(), 4096, true).err(),
            Some(ShmError::AlreadyTaken)
        );

        // Fresh duplicated RW handle: oversized sizes (> 4096) are rejected by VirtualQuery / MapViewOfFile.
        let dup_rw = owner
            .native()
            .duplicate_raw(false)
            .expect("duplicate raw rw");
        assert_eq!(
            SharedMemory::from_inherited(dup_rw, 8192, false).err(),
            Some(ShmError::SizeMismatch { requested: 8192 })
        );
        assert_eq!(
            SharedMemory::from_inherited(dup_rw, 4097, true).err(),
            Some(ShmError::SizeMismatch { requested: 4097 })
        );
        // Handle was not closed on failure, so adopting with exact valid size succeeds.
        let adopted =
            SharedMemory::from_inherited(dup_rw, 4096, false).expect("adopt exact 4 KiB rw");
        assert_eq!(&adopted.as_slice()[..8], b"FEATHER!");
        drop(adopted);

        // Fresh duplicated RO handle: attempting RW mapping fails with ERROR_ACCESS_DENIED (5).
        let dup_ro = owner
            .native()
            .duplicate_raw(true)
            .expect("duplicate raw ro");
        assert_eq!(
            SharedMemory::from_inherited(dup_ro, 4096, false).err(),
            Some(ShmError::MapFailed {
                code: ERROR_ACCESS_DENIED,
            })
        );
        let mut adopted_ro =
            SharedMemory::from_inherited(dup_ro, 4096, true).expect("adopt 4 KiB ro");
        assert!(adopted_ro.is_read_only());
        assert_eq!(adopted_ro.as_mut_slice().err(), Some(ShmError::ReadOnly));
        assert_eq!(&adopted_ro.as_slice()[..8], b"FEATHER!");
        drop(adopted_ro);

        // Test un-adopted raw duplicate cleanup helper compiles and does not leak.
        let raw_extra = owner.native().duplicate_raw(true).expect("dup");
        ffi::close_raw_handle(raw_extra);
    }

    #[test]
    fn from_child_env_errors_cleanly_when_unset() {
        assert_eq!(
            SharedMemory::from_child_env_named(
                "FEATHER_TEST_UNSET_SHM_HANDLE",
                "FEATHER_TEST_UNSET_SHM_SIZE",
                true,
            )
            .err(),
            Some(ShmError::MissingEnvVar(
                "FEATHER_TEST_UNSET_SHM_HANDLE".to_string()
            ))
        );
    }

    #[test]
    fn repeated_create_duplicate_drop_cycles_leak_zero_handles() {
        // Warm up once so any one-time OS/CRT handles are already open.
        let warm = SharedMemory::create(64 * 1024).expect("warmup");
        drop(warm);

        let before = ffi::current_handle_count().expect("GetProcessHandleCount before");
        for i in 0..200u32 {
            let size = if i.is_multiple_of(10) {
                2 * 1024 * 1024
            } else {
                16 * 1024
            };
            let mut shm = SharedMemory::create(size).expect("create shm");
            shm.as_mut_slice().expect("rw")[0] = (i & 0xFF) as u8;
            let ro = shm.duplicate(true).expect("dup ro");
            assert_eq!(ro.as_slice()[0], (i & 0xFF) as u8);
            drop(ro);
            drop(shm);
        }
        let after = ffi::current_handle_count().expect("GetProcessHandleCount after");
        // Allow small background thread jitter from Rust's test harness while
        // catching any per-iteration leak (200 cycles would leak 400 handles!).
        assert!(
            after <= before + 4,
            "handle leak detected across 200 shm create/dup/drop cycles: before={before}, after={after}"
        );
    }

    #[test]
    fn frame_slot_roundtrip_and_hostile_header_validation() {
        // 1920x1080 RGBA (~7.91 MiB).
        let mut slot = SharedFrameSlot::create(1920, 1080).expect("create 1080p slot");
        assert_eq!(slot.payload_capacity(), 1920 * 1080 * 4);

        let written = slot
            .write_frame_with(1920, 1080, 7, |pixels| {
                assert_eq!(pixels.len(), 1920 * 1080 * 4);
                pixels[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0xFF]);
                let last = pixels.len() - 4;
                pixels[last..].copy_from_slice(&[0xAA, 0xBB, 0xCC, 0xFF]);
            })
            .expect("write 1080p frame");
        assert_eq!(written.width, 1920);
        assert_eq!(written.height, 1080);
        assert_eq!(written.stride, 1920 * 4);
        assert_eq!(written.generation, 7);
        assert_eq!(written.byte_len, 1920 * 1080 * 4);

        let (read_hdr, pixels) = slot.read_frame().expect("read 1080p frame");
        assert_eq!(read_hdr, written);
        assert_eq!(&pixels[0..4], &[0x11, 0x22, 0x33, 0xFF]);
        assert_eq!(&pixels[pixels.len() - 4..], &[0xAA, 0xBB, 0xCC, 0xFF]);

        // Dimension bounds checks.
        assert!(matches!(
            FrameHeader::new_rgba(0, 100, 1),
            Err(ShmError::InvalidFrame(_))
        ));
        assert!(matches!(
            FrameHeader::new_rgba(100, 0, 1),
            Err(ShmError::InvalidFrame(_))
        ));
        assert!(matches!(
            FrameHeader::new_rgba(MAX_FRAME_DIMENSION + 1, 1, 1),
            Err(ShmError::InvalidFrame(_))
        ));
        assert!(matches!(
            FrameHeader::new_rgba(1, MAX_FRAME_DIMENSION + 1, 1),
            Err(ShmError::InvalidFrame(_))
        ));
        // 8192x8192x4 = 256 MiB > 64 MiB MAX_SHM_BYTES.
        assert!(matches!(
            FrameHeader::new_rgba(MAX_FRAME_DIMENSION, MAX_FRAME_DIMENSION, 1),
            Err(ShmError::InvalidFrame(_))
        ));

        // Simulate a compromised content process mutating header bytes in shared memory.
        let mut small = SharedFrameSlot::create(64, 64).expect("create 64x64 slot");
        let base_hdr = small
            .write_frame(64, 64, 1, &vec![0x55; 64 * 64 * 4])
            .expect("write 64x64");

        // 1. Corrupt magic.
        small.shared_memory_mut().as_mut_slice().expect("rw")[0] ^= 0xFF;
        assert!(matches!(small.read_frame(), Err(ShmError::InvalidFrame(_))));

        // 2. Corrupt byte_len to exceed slot capacity (claiming 128x128 inside a 64x64 slot).
        let oversized_hdr = FrameHeader {
            width: 128,
            height: 128,
            stride: 128 * 4,
            byte_len: 128 * 128 * 4,
            ..base_hdr
        };
        small.shared_memory_mut().as_mut_slice().expect("rw")[..FRAME_HEADER_BYTES]
            .copy_from_slice(&oversized_hdr.encode());
        assert!(matches!(small.read_frame(), Err(ShmError::InvalidFrame(_))));

        // 3. Corrupt stride (not multiple of 4).
        let bad_stride = FrameHeader {
            stride: 64 * 4 + 2,
            byte_len: (64 * 4 + 2) * 64,
            ..base_hdr
        };
        small.shared_memory_mut().as_mut_slice().expect("rw")[..FRAME_HEADER_BYTES]
            .copy_from_slice(&bad_stride.encode());
        assert!(matches!(small.read_frame(), Err(ShmError::InvalidFrame(_))));

        // 4. FrameReadyNotice 16-byte roundtrip & validation.
        let notice = FrameReadyNotice::new(42, 1920, 1080);
        let raw = notice.to_bytes();
        assert_eq!(raw.len(), 16);
        assert_eq!(FrameReadyNotice::from_bytes(&raw).expect("decode"), notice);
        assert!(matches!(
            FrameReadyNotice::from_bytes(&raw[..15]),
            Err(ShmError::InvalidFrame(_))
        ));
    }
}
