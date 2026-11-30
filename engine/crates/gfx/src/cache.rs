//! The process-wide font cache and the glyph cache budget.
//!
//! DirectWrite state is one for the process: the factory, the system font
//! collection, loaded font files (shared by their bytes), and matched faces
//! and text formats (shared by every [`Font`](crate::Font) made from the same
//! description, on any thread). It is created with the first [`Context`]
//! and destroyed with the last, so nothing of it outlives the crate's
//! objects.
//!
//! Direct2D's glyph cache is per thread: it belongs to the context's
//! Direct2D factory, and a context replaces that factory after drawing text
//! when it is 2 seconds old or what drawing kept passes its budget (see
//! [`Context::set_glyph_budget`]).

use crate::context::Context;
use crate::error::{Result, check};
use crate::ffi;

/// What the font cache holds and how often it was used, for memory
/// measurements and tests. Counts are for the whole process.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontCacheStats {
    /// Distinct loaded font files held.
    pub files: u64,
    /// Their bytes as given: WOFF and WOFF2 files are kept packed.
    pub file_bytes: u64,
    /// Files no library holds any more, kept for the next page.
    pub unused_files: u64,
    pub unused_file_bytes: u64,
    /// The most `unused_file_bytes` may be ([`set_font_cache_budget`]).
    pub file_budget: u64,
    /// WOFF and WOFF2 files unpacked now: a packed file is unpacked while
    /// DirectWrite reads it, and given back when it has stopped.
    pub unpacked_bytes: u64,
    /// Times a packed file was unpacked.
    pub unpacks: u64,
    /// Files added that were already in the cache, and that were not.
    pub file_hits: u64,
    pub file_misses: u64,
    pub file_evictions: u64,
    /// Library collections alive, and how often a library got one another
    /// library had already built (the same files under the same names).
    pub snapshots: u64,
    pub snapshot_hits: u64,
    pub snapshot_misses: u64,
    /// Matched faces (a family list, weight and style looked up once for
    /// every size) held, found and made.
    pub faces: u64,
    pub face_hits: u64,
    pub face_misses: u64,
    pub face_evictions: u64,
    /// Text formats (a face at a size) held, found and made.
    pub formats: u64,
    pub format_hits: u64,
    pub format_misses: u64,
    pub format_evictions: u64,
}

/// What a thread's Direct2D glyph cache is estimated to hold.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphCacheStats {
    /// What carrying out drawing added to the process's private bytes since
    /// the current factory was made: what Direct2D rasterised and kept. An
    /// estimate, since other threads allocate and free meanwhile.
    pub estimate: u64,
    /// When `estimate` passes this, the context starts a new factory. 0
    /// means never.
    pub budget: u64,
    /// New factories started, for the budget or by
    /// [`Context::trim_glyph_cache`].
    pub generations: u64,
}

/// The glyph cache budget of every context: 4 MiB.
pub const DEFAULT_GLYPH_BUDGET: u64 = 4 << 20;

/// The font cache's counts now. All zero (but the budget) when no context
/// exists anywhere in the process.
pub fn font_cache_stats() -> FontCacheStats {
    let mut stats = FontCacheStats::default();
    // SAFETY: `stats` is a live, writable struct of the layout the ABI declares.
    let status = unsafe { ffi::fg_font_cache_stats(&mut stats) };
    debug_assert_eq!(status, ffi::FG_OK);
    stats
}

/// The most bytes of font files no library holds that the cache keeps for
/// later pages (8 MiB unless changed). Files over it go at once, least
/// recently used first.
pub fn set_font_cache_budget(unused_file_bytes: u64) {
    let status = ffi::fg_font_cache_set_budget(unused_file_bytes);
    debug_assert_eq!(status, ffi::FG_OK);
}

/// Lets go of every font file, face and text format nothing uses now.
pub fn trim_font_cache() {
    let status = ffi::fg_font_cache_trim();
    debug_assert_eq!(status, ffi::FG_OK);
}

/// The glyph cache budget of contexts created from now on (each thread's
/// first object makes its context). [`DEFAULT_GLYPH_BUDGET`] unless changed;
/// 0 means no budget.
pub fn set_default_glyph_budget(bytes: u64) {
    let status = ffi::fg_set_default_glyph_budget(bytes);
    debug_assert_eq!(status, ffi::FG_OK);
}

impl Context {
    /// This thread's glyph cache estimate and budget.
    pub fn glyph_stats(&self) -> Result<GlyphCacheStats> {
        let mut stats = GlyphCacheStats::default();
        // SAFETY: the context is alive and of this thread; `stats` is writable.
        check(unsafe { ffi::fg_context_glyph_stats(self.raw(), &mut stats) })?;
        Ok(stats)
    }

    /// Sets this thread's glyph cache budget. Direct2D gives the memory of
    /// rasterised glyphs back only with its factory, so at the end of a
    /// drawing that drew text the context makes a new factory and surfaces
    /// move to it, when the factory is 2 seconds old or drawing has kept
    /// more than `bytes`: the old cache goes, at the cost of rasterising
    /// glyphs again at the next drawing (one frame in 2 seconds, for a page
    /// that is redrawn all the time). 0 turns this off.
    pub fn set_glyph_budget(&self, bytes: u64) -> Result<()> {
        // SAFETY: the context is alive and of this thread.
        check(unsafe { ffi::fg_context_set_glyph_budget(self.raw(), bytes) })
    }

    /// Lets go of this thread's glyph cache now, whatever the budget: for a
    /// tab that goes to the background, say. Surfaces in the middle of an
    /// opacity group let go of it when they next draw.
    pub fn trim_glyph_cache(&self) -> Result<()> {
        // SAFETY: the context is alive and of this thread.
        check(unsafe { ffi::fg_context_trim_glyphs(self.raw()) })
    }
}
