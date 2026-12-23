//! Delta creation, patching, and approximate change counting.
//!
//! Git's `diff-delta`, `patch-delta` and `diffcore-delta` live here.
//! `plan/diff-delta.md`, `plan/patch-delta.md` and `plan/diffcore-delta.md`
//! map the C APIs to these names.

mod core;
mod delta;
mod patch;

pub use core::{Changes, SpanCounts, count_changes};
pub use delta::{DeltaIndex, delta};
pub use patch::patch;
