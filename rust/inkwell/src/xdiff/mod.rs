//! Line diffs and three-way merges, from git's `xdiff/` (LibXDiff by Davide
//! Libenzi, as changed by git).
//!
//! The submodules follow git's files: [`utils`] is `xutils.c`,
//! [`prepare`] is `xprepare.c`, [`diffi`] is `xdiffi.c`, [`patience`] is
//! `xpatience.c`, [`histogram`] is `xhistogram.c`, [`emit`] is `xemit.c`
//! and [`merge`] is `xmerge.c`. [`diffi::diff`] (`xdl_diff`) and
//! [`merge::merge`] (`xdl_merge`) are the entry points. The types from
//! `xtypes.h` are here. `plan/xdiff.md` lists the correspondence and what
//! replaces git's allocation helpers.

pub mod diffi;
pub mod emit;
pub mod histogram;
pub mod merge;
pub mod patience;
pub mod prepare;
pub mod utils;

/// Why a diff failed, where git's functions return -1 for something other
/// than a failed allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Histogram diff found more than 64 different lines in one bucket of
    /// its hash table, and gave up (git's `scanA`).
    HistogramChain,
    /// A file has `u32::MAX` lines or more, more than histogram diff
    /// counts.
    TooManyLines,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::HistogramChain => "histogram diff: too many different lines in one hash bucket",
            Error::TooManyLines => "histogram diff: too many lines",
        })
    }
}

impl std::error::Error for Error {}

/// A test for lines to ignore, such as a compiled `--ignore-matching-lines`
/// regular expression. It gets the whole line, newline included.
pub type LineFilter<'p> = &'p dyn Fn(&[u8]) -> bool;

/// How to diff (`xpparam_t`).
#[derive(Clone, Copy, Default)]
pub struct Params<'p> {
    /// Diff flags, such as [`IGNORE_WHITESPACE`] or [`HISTOGRAM_DIFF`].
    pub flags: u64,
    /// A change whose lines all pass one of these is ignored
    /// (`ignore_regex`), as for `--ignore-matching-lines`.
    pub ignore_regex: &'p [LineFilter<'p>],
    /// Lines that patience diff keeps unchanged if it can (`anchors`), as
    /// for `--anchored`: a line is an anchor if it starts with one of these.
    pub anchors: &'p [&'p [u8]],
}

/// One change of a diff (`xdchange_t`): `chg1` lines from line `i1` of the
/// old file became `chg2` lines from line `i2` of the new file. Lines count
/// from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// The first changed line of the old file, or where lines were added.
    pub i1: isize,
    /// The first changed line of the new file, or where lines were removed.
    pub i2: isize,
    /// How many lines of the old file changed.
    pub chg1: isize,
    /// How many lines of the new file changed.
    pub chg2: isize,
    /// Whether the change is to be ignored, for `IGNORE_BLANK_LINES` or
    /// [`Params::ignore_regex`].
    pub ignore: bool,
}

/// One line of a file (`xrecord_t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record<'a> {
    /// The line, with its newline if it has one.
    pub line: &'a [u8],
    /// Where the line starts in the file.
    pub offset: usize,
    /// The line's equivalence class (`minimal_perfect_hash`): lines of
    /// either file that are equal under the diff's whitespace flags have
    /// the same class, numbered from 0 in the order first seen.
    pub class: usize,
}

/// One side of a diff (`xdfile_t`).
#[derive(Clone, Debug)]
pub struct File<'a> {
    /// The whole file.
    pub data: &'a [u8],
    /// Its lines (`recs`, `nrec`).
    pub recs: Vec<Record<'a>>,
    /// The first line not in the common prefix of both files (`dstart`).
    pub dstart: isize,
    /// The last line not in the common suffix of both files (`dend`).
    pub dend: isize,
    /// Which lines are changed, with an unchanged entry before the first
    /// line and after the last, as git's `changed[-1]` and
    /// `changed[nrec]`.
    changed: Vec<bool>,
    /// The lines the diff algorithm compares, by index into
    /// [`recs`](Self::recs) (`reference_index`, `nreff`): those not already
    /// known to be changed.
    pub reference_index: Vec<usize>,
}

impl<'a> File<'a> {
    /// The number of lines (`nrec`).
    pub fn nrec(&self) -> usize {
        self.recs.len()
    }

    /// Whether line `i` is changed (`changed[i]`). Lines -1 and
    /// [`nrec`](Self::nrec) are never changed.
    ///
    /// # Arguments
    ///
    /// * `i`: the line, from -1 to `nrec`.
    pub fn changed(&self, i: isize) -> bool {
        self.changed[(i + 1) as usize]
    }

    /// Mark line `i` as changed or not (`changed[i] = value`).
    ///
    /// # Arguments
    ///
    /// * `i`: the line, from 0 to `nrec - 1`.
    /// * `value`: whether it is changed.
    pub fn set_changed(&mut self, i: isize, value: bool) {
        self.changed[(i + 1) as usize] = value;
    }

    /// Which lines are changed, from line 0 to `nrec - 1`.
    pub fn changed_lines(&self) -> &[bool] {
        &self.changed[1..self.changed.len() - 1]
    }

    /// Which lines are changed, from line 0 to `nrec - 1`, to update.
    pub fn changed_lines_mut(&mut self) -> &mut [bool] {
        let n = self.changed.len();
        &mut self.changed[1..n - 1]
    }
}

/// Both sides of a diff (`xdfenv_t`).
#[derive(Clone, Debug)]
pub struct Env<'a> {
    /// The old file (`xdf1`).
    pub file1: File<'a>,
    /// The new file (`xdf2`).
    pub file2: File<'a>,
}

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
