//! # y901-core
//!
//! Pure, platform-independent primitives for Y901.
//!
//! This crate intentionally contains no windowing, rendering, terminal, PTY or
//! widget state. It only provides reusable data structures and Unicode display
//! width rules shared by the framework and optional extensions.
//!
//! Terminal state lives in the separate `y901-extras` extension crate.

#![deny(missing_docs)]

/// Sorted interval sets used by layout and invalidation.
pub mod interval;
/// Unicode display-width primitives shared by text layout and renderers.
pub mod text;

pub use interval::IntervalSet;
pub use text::char_width;
