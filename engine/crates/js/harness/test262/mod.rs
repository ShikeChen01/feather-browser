//! Runner for test262, the official ECMAScript conformance suite
//! (`engine/conformance/test262`, fetched with
//! `node conformance/fetch.mjs test262`).
//!
//! Shared by `examples/test262.rs` (the command-line runner) and
//! `tests/test262.rs` through `#[path]`, like `harness/suite.rs`. It uses
//! only `std` and the public interface of `feather_js`, so a crate that
//! holds an interpreter can include it the same way.
//!
//! * [`meta`] reads a test's YAML front matter.
//! * [`engine`] is the interface to the thing under test: the [`Engine`]
//!   trait, with [`ParseOnly`] as its one implementation today.
//! * [`runner`] finds the tests, builds the runs each one asks for (sloppy
//!   and strict, module, raw; harness files in front) and judges outcomes.
//! * [`report`] prints the scores and writes the result files.

#![allow(dead_code, unused_imports)]

pub mod engine;
pub mod interp;
pub mod meta;
pub mod report;
pub mod runner;

pub use engine::{Engine, ParseOnly};
pub use interp::Interp;
pub use meta::{Metadata, Phase};
pub use runner::{Options, Suite};
