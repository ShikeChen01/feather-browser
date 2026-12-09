//! The per-thread native context: COM plus the DirectWrite, Direct2D and WIC
//! factories.
//!
//! The first font, font library, surface or image made on a thread creates
//! the context, and every such object holds a reference to it. It is torn
//! down when the last one is dropped, in ordinary code on that thread, never
//! in a thread-exit callback, where releasing COM is not safe.

use std::cell::RefCell;
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};

use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;

pub(crate) struct ContextInner {
    raw: NonNull<ffi::FgContext>,
}

impl ContextInner {
    pub(crate) fn raw(&self) -> *mut ffi::FgContext {
        self.raw.as_ptr()
    }
}

impl Drop for ContextInner {
    fn drop(&mut self) {
        // SAFETY: `raw` is destroyed once, after every object made from it (each held this `Rc`).
        let status = unsafe { ffi::fg_context_destroy(self.raw.as_ptr()) };
        debug_assert_eq!(status, ffi::FG_OK);
    }
}

thread_local! {
    static CURRENT: RefCell<Weak<ContextInner>> = const { RefCell::new(Weak::new()) };
}

/// This thread's context, created if it does not exist.
pub(crate) fn current() -> Result<Rc<ContextInner>> {
    CURRENT
        .try_with(|slot| {
            if let Some(existing) = slot.borrow().upgrade() {
                return Ok(existing);
            }
            let mut raw = ptr::null_mut();
            // SAFETY: `raw` is a live local for the context pointer to be written to.
            check(unsafe { ffi::fg_context_create(&mut raw) })?;
            let raw = NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?;
            let created = Rc::new(ContextInner { raw });
            *slot.borrow_mut() = Rc::downgrade(&created);
            Ok(created)
        })
        // The thread is exiting and its thread-locals are already gone.
        .unwrap_or(Err(Error::new(ErrorKind::Internal)))
}

/// Keeps this thread's graphics context alive.
///
/// Fonts, font libraries, surfaces and images do that by themselves, so
/// holding a `Context` is never required. It is worth holding one for the life of a thread that
/// creates and drops such objects repeatedly: otherwise each time the last
/// one goes, COM and the factories are torn down, and built again for the
/// next.
#[derive(Clone)]
pub struct Context {
    _inner: Rc<ContextInner>,
}

impl Context {
    pub(crate) fn raw(&self) -> *mut ffi::FgContext {
        self._inner.raw()
    }

    /// Returns a handle to the calling thread's context, initialising COM and
    /// creating the DirectWrite, Direct2D and WIC factories if this is the
    /// first use on the thread.
    pub fn acquire() -> Result<Context> {
        Ok(Context { _inner: current()? })
    }
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context").finish_non_exhaustive()
    }
}
