//! Length-prefixed framed IPC over inherited Windows anonymous pipes.
//!
//! Wire format: a 4-byte little-endian `u32` payload length followed by that
//! many raw payload bytes, capped at [`MAX_IPC_MESSAGE_BYTES`] (16 MiB).

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ffi::{
    self, FEATHER_IPC_EOF, FEATHER_IPC_INVALID_HANDLE, FEATHER_IPC_OK, FEATHER_IPC_PARTIAL_EOF,
    PipeHandle,
};

/// Maximum single IPC message payload size (16 MiB).
pub const MAX_IPC_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Environment variable passing the child's inherited IPC read pipe handle.
pub const ENV_IPC_READ_HANDLE: &str = "FEATHER_SANDBOX_IPC_READ";

/// Environment variable passing the child's inherited IPC write pipe handle.
pub const ENV_IPC_WRITE_HANDLE: &str = "FEATHER_SANDBOX_IPC_WRITE";

/// Messages up to this size are coalesced with their 4-byte length prefix on
/// the stack so small frames complete in a single `WriteFile` syscall.
const INLINE_WRITE_LIMIT: usize = 4096;

static CHILD_IPC_TAKEN: AtomicBool = AtomicBool::new(false);

/// Errors returned by [`IpcChannel`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcError {
    /// The peer closed the pipe cleanly before the next frame.
    Closed,
    /// The peer closed the pipe in the middle of a length prefix or payload.
    UnexpectedEof,
    /// The frame payload exceeded the allowed maximum size.
    MessageTooLarge { len: usize, limit: usize },
    /// Could not reserve heap memory for the incoming payload.
    OutOfMemory { requested: usize },
    /// Required child IPC environment variable was missing or unparseable.
    MissingEnvVar(&'static str),
    /// [`IpcChannel::from_child_env`] was already called in this process.
    AlreadyTaken,
    /// One of the inherited handles is invalid or not an anonymous pipe.
    InvalidHandle { code: u32 },
    /// Underlying Windows pipe I/O failure.
    Io { code: u32 },
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpcError::Closed => write!(f, "IPC channel closed by peer"),
            IpcError::UnexpectedEof => write!(f, "IPC pipe closed mid-message"),
            IpcError::MessageTooLarge { len, limit } => {
                write!(f, "IPC message size {len} exceeds limit {limit}")
            }
            IpcError::OutOfMemory { requested } => {
                write!(f, "failed to allocate {requested} bytes for IPC payload")
            }
            IpcError::MissingEnvVar(name) => {
                write!(f, "missing or invalid IPC environment variable {name}")
            }
            IpcError::AlreadyTaken => {
                write!(f, "child IPC channel was already acquired in this process")
            }
            IpcError::InvalidHandle { code } => {
                write!(f, "invalid IPC pipe handle (Windows error {code})")
            }
            IpcError::Io { code } => write!(f, "IPC pipe I/O failed (Windows error {code})"),
        }
    }
}

impl std::error::Error for IpcError {}

/// Bidirectional, length-prefixed framed IPC channel backed by two anonymous
/// Windows pipes. Methods take `&mut self`, so one channel is never read or
/// written from two threads at once.
pub struct IpcChannel {
    read: Option<PipeHandle>,
    write: Option<PipeHandle>,
}

impl IpcChannel {
    /// Wraps two owned pipe ends.
    pub(crate) fn from_pipes(read: PipeHandle, write: PipeHandle) -> Self {
        Self {
            read: Some(read),
            write: Some(write),
        }
    }

    /// Connects a sandboxed child process to its parent's IPC pipes using the
    /// handle values passed via [`ENV_IPC_READ_HANDLE`] and
    /// [`ENV_IPC_WRITE_HANDLE`].
    ///
    /// May succeed at most once per process so the inherited handles are never
    /// double-closed (which would fault under strict handle checks).
    pub fn from_child_env() -> Result<Self, IpcError> {
        let read_raw = parse_handle_env(ENV_IPC_READ_HANDLE)?;
        let write_raw = parse_handle_env(ENV_IPC_WRITE_HANDLE)?;
        if read_raw == write_raw {
            return Err(IpcError::InvalidHandle { code: 6 });
        }

        if CHILD_IPC_TAKEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(IpcError::AlreadyTaken);
        }

        let read = match PipeHandle::adopt_inherited(read_raw) {
            Ok(handle) => handle,
            Err(code) => {
                CHILD_IPC_TAKEN.store(false, Ordering::Release);
                return Err(IpcError::InvalidHandle { code });
            }
        };
        let write = match PipeHandle::adopt_inherited(write_raw) {
            Ok(handle) => handle,
            Err(code) => {
                // Keep the validated read end open: the handle value came from
                // the environment, and a later retry must be able to adopt it.
                std::mem::forget(read);
                CHILD_IPC_TAKEN.store(false, Ordering::Release);
                return Err(IpcError::InvalidHandle { code });
            }
        };
        Ok(Self::from_pipes(read, write))
    }

    /// Creates a connected in-process pair of [`IpcChannel`] endpoints backed
    /// by OS anonymous pipes.
    pub fn pair() -> Result<(Self, Self), IpcError> {
        let (a_read, a_write, b_read, b_write) =
            ffi::pipe_pair().map_err(|code| IpcError::Io { code })?;
        Ok((
            Self::from_pipes(a_read, a_write),
            Self::from_pipes(b_read, b_write),
        ))
    }

    /// Sends one length-prefixed frame. Rejects payloads larger than
    /// [`MAX_IPC_MESSAGE_BYTES`].
    pub fn send(&mut self, msg: &[u8]) -> Result<(), IpcError> {
        if msg.len() > MAX_IPC_MESSAGE_BYTES {
            return Err(IpcError::MessageTooLarge {
                len: msg.len(),
                limit: MAX_IPC_MESSAGE_BYTES,
            });
        }
        if self.write.is_none() {
            return Err(IpcError::Closed);
        }

        let header = (msg.len() as u32).to_le_bytes();
        if msg.len() <= INLINE_WRITE_LIMIT {
            let mut stack_buf = [0u8; 4 + INLINE_WRITE_LIMIT];
            stack_buf[..4].copy_from_slice(&header);
            stack_buf[4..4 + msg.len()].copy_from_slice(msg);
            self.write_all(&stack_buf[..4 + msg.len()])
        } else {
            self.write_all(&header)?;
            self.write_all(msg)
        }
    }

    /// Receives one length-prefixed frame, capped at [`MAX_IPC_MESSAGE_BYTES`].
    pub fn recv(&mut self) -> Result<Vec<u8>, IpcError> {
        self.recv_with_limit(MAX_IPC_MESSAGE_BYTES)
    }

    /// Receives one length-prefixed frame, rejecting any message larger than
    /// `max_bytes.min(MAX_IPC_MESSAGE_BYTES)`.
    pub fn recv_with_limit(&mut self, max_bytes: usize) -> Result<Vec<u8>, IpcError> {
        let effective_limit = max_bytes.min(MAX_IPC_MESSAGE_BYTES);
        if self.read.is_none() {
            return Err(IpcError::Closed);
        }

        let mut header = [0u8; 4];
        match self.read_exact_raw(&mut header)? {
            ReadOutcome::Ok => {}
            ReadOutcome::CleanEof => return Err(IpcError::Closed),
            ReadOutcome::PartialEof => return Err(IpcError::UnexpectedEof),
        }

        let len = u32::from_le_bytes(header) as usize;
        if len > effective_limit {
            return Err(IpcError::MessageTooLarge {
                len,
                limit: effective_limit,
            });
        }
        if len == 0 {
            return Ok(Vec::new());
        }

        let mut payload = Vec::new();
        payload
            .try_reserve_exact(len)
            .map_err(|_| IpcError::OutOfMemory { requested: len })?;
        payload.resize(len, 0);

        match self.read_exact_raw(&mut payload)? {
            ReadOutcome::Ok => Ok(payload),
            ReadOutcome::CleanEof | ReadOutcome::PartialEof => Err(IpcError::UnexpectedEof),
        }
    }

    /// Closes the write end of the channel early to signal EOF to the peer
    /// while leaving the read end open.
    pub fn close_write(&mut self) {
        self.write = None;
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), IpcError> {
        let Some(write) = self.write.as_ref() else {
            return Err(IpcError::Closed);
        };
        match write.write_all(data) {
            (FEATHER_IPC_OK, _) => Ok(()),
            (FEATHER_IPC_EOF, _) => Err(IpcError::Closed),
            (FEATHER_IPC_INVALID_HANDLE, code) => Err(IpcError::InvalidHandle { code }),
            (_, code) => Err(IpcError::Io { code }),
        }
    }

    fn read_exact_raw(&mut self, buf: &mut [u8]) -> Result<ReadOutcome, IpcError> {
        let Some(read) = self.read.as_ref() else {
            return Ok(ReadOutcome::CleanEof);
        };
        match read.read_exact(buf) {
            (FEATHER_IPC_OK, _) => Ok(ReadOutcome::Ok),
            (FEATHER_IPC_EOF, _) => Ok(ReadOutcome::CleanEof),
            (FEATHER_IPC_PARTIAL_EOF, _) => Ok(ReadOutcome::PartialEof),
            (FEATHER_IPC_INVALID_HANDLE, code) => Err(IpcError::InvalidHandle { code }),
            (_, code) => Err(IpcError::Io { code }),
        }
    }
}

enum ReadOutcome {
    Ok,
    CleanEof,
    PartialEof,
}

fn parse_handle_env(name: &'static str) -> Result<usize, IpcError> {
    let raw = std::env::var(name).map_err(|_| IpcError::MissingEnvVar(name))?;
    let val = raw
        .trim()
        .parse::<usize>()
        .map_err(|_| IpcError::MissingEnvVar(name))?;
    if val == 0 || val == usize::MAX {
        return Err(IpcError::MissingEnvVar(name));
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_pair_round_trips_empty_small_and_large_frames() {
        let (mut a, mut b) = IpcChannel::pair().expect("pair");

        // Empty frame.
        a.send(b"").expect("send empty");
        assert_eq!(b.recv().expect("recv empty"), b"");

        // Small frame.
        b.send(b"hello feather sandbox").expect("send small");
        assert_eq!(a.recv().expect("recv small"), b"hello feather sandbox");

        // 1 MiB frame streamed across a background thread (exceeds 64 KiB pipe buffer).
        let payload: Vec<u8> = (0..(1024 * 1024)).map(|i| (i % 251) as u8).collect();
        let expected = payload.clone();
        let sender = std::thread::spawn(move || {
            a.send(&payload).expect("send 1 MiB");
            a
        });
        let received = b.recv().expect("recv 1 MiB");
        assert_eq!(received.len(), expected.len());
        assert_eq!(received, expected);
        let a = sender.join().expect("sender thread");

        // Dropping peer write end produces clean `IpcError::Closed`.
        drop(a);
        assert_eq!(b.recv(), Err(IpcError::Closed));
    }

    #[test]
    fn ipc_rejects_oversized_messages_on_send_and_recv() {
        let (mut a, mut b) = IpcChannel::pair().expect("pair");

        // Limit enforcement on send (> MAX_IPC_MESSAGE_BYTES).
        let oversized = vec![0u8; MAX_IPC_MESSAGE_BYTES + 1];
        assert_eq!(
            a.send(&oversized),
            Err(IpcError::MessageTooLarge {
                len: MAX_IPC_MESSAGE_BYTES + 1,
                limit: MAX_IPC_MESSAGE_BYTES,
            })
        );
        drop(oversized);

        // Limit enforcement on recv_with_limit.
        a.send(&[0xAB; 64]).expect("send 64 bytes");
        assert_eq!(
            b.recv_with_limit(32),
            Err(IpcError::MessageTooLarge { len: 64, limit: 32 })
        );

        // Close write end -> peer sees Closed on send if read end dropped.
        drop(b);
        assert_eq!(a.send(b"after close"), Err(IpcError::Closed));
    }

    #[test]
    fn from_child_env_errors_cleanly_when_unset() {
        assert!(matches!(
            IpcChannel::from_child_env(),
            Err(IpcError::MissingEnvVar(ENV_IPC_READ_HANDLE))
        ));
    }

    #[test]
    fn ipc_detects_truncated_frame_as_unexpected_eof() {
        let (mut a, mut b) = IpcChannel::pair().expect("pair");
        // Manually write a 4-byte header claiming 100 bytes, then only 10 bytes, then close.
        let mut partial = Vec::new();
        partial.extend_from_slice(&100u32.to_le_bytes());
        partial.extend_from_slice(&[7u8; 10]);
        a.write_all(&partial).expect("write partial");
        drop(a);

        assert_eq!(b.recv(), Err(IpcError::UnexpectedEof));
    }

    #[test]
    fn close_write_signals_eof_but_keeps_reading() {
        let (mut a, mut b) = IpcChannel::pair().expect("pair");
        b.send(b"still readable").expect("send");
        a.close_write();
        assert_eq!(a.send(b"x"), Err(IpcError::Closed));
        assert_eq!(b.recv(), Err(IpcError::Closed));
        assert_eq!(a.recv().expect("recv"), b"still readable");
    }
}
