//! Line diffs and three-way merges, from git's `xdiff/` (LibXDiff by Davide
//! Libenzi, as changed by git).
//!
//! The submodules follow git's files: [`utils`] is `xutils.c`.
//! `plan/xdiff.md` lists the correspondence and what replaces git's
//! allocation helpers.

pub mod utils;

/// `XDF_NEED_MINIMAL`: spend extra time to find the smallest diff.
pub const NEED_MINIMAL: u64 = 1 << 0;
/// `XDF_IGNORE_WHITESPACE` (`-w`): ignore all whitespace.
pub const IGNORE_WHITESPACE: u64 = 1 << 1;
/// `XDF_IGNORE_WHITESPACE_CHANGE` (`-b`): ignore changes in the amount of
/// whitespace.
pub const IGNORE_WHITESPACE_CHANGE: u64 = 1 << 2;
/// `XDF_IGNORE_WHITESPACE_AT_EOL`: ignore whitespace at the end of a line.
pub const IGNORE_WHITESPACE_AT_EOL: u64 = 1 << 3;
/// `XDF_IGNORE_CR_AT_EOL`: ignore a carriage return at the end of a line.
pub const IGNORE_CR_AT_EOL: u64 = 1 << 4;
/// `XDF_WHITESPACE_FLAGS`: all of the whitespace flags.
pub const WHITESPACE_FLAGS: u64 =
    IGNORE_WHITESPACE | IGNORE_WHITESPACE_CHANGE | IGNORE_WHITESPACE_AT_EOL | IGNORE_CR_AT_EOL;
/// `XDF_IGNORE_BLANK_LINES`: ignore changes whose lines are all blank.
pub const IGNORE_BLANK_LINES: u64 = 1 << 7;
/// `XDF_PATIENCE_DIFF`: use the patience algorithm.
pub const PATIENCE_DIFF: u64 = 1 << 14;
/// `XDF_HISTOGRAM_DIFF`: use the histogram algorithm.
pub const HISTOGRAM_DIFF: u64 = 1 << 15;
/// `XDF_DIFF_ALGORITHM_MASK`: the flags that choose the algorithm.
pub const DIFF_ALGORITHM_MASK: u64 = PATIENCE_DIFF | HISTOGRAM_DIFF | NEED_MINIMAL;
/// `XDF_INDENT_HEURISTIC`: slide changes to where the indentation suggests.
pub const INDENT_HEURISTIC: u64 = 1 << 23;

/// The algorithm flags in `flags` (`XDF_DIFF_ALG`).
///
/// # Arguments
///
/// * `flags`: diff flags.
pub fn diff_alg(flags: u64) -> u64 {
    flags & DIFF_ALGORITHM_MASK
}
