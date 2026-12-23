//! Myers' diff, sliding changes into place, and the edit script, from
//! `git/xdiff/xdiffi.c` and `git/xdiff/xdiffi.h`.
//!
//! [`do_diff`] marks which lines of each file are changed,
//! [`change_compact`] moves groups of changed lines to where they read
//! best, and [`build_script`] lists the changes. [`diff`] does all of that
//! and writes the hunks; [`diff_hunks`] reports only their ranges.

use std::ops::{Index, IndexMut};

use crate::ctype::is_space;

use super::emit::{EmitConf, emit_diff, get_hunk};
use super::histogram::do_histogram_diff;
use super::patience::do_patience_diff;
use super::prepare::prepare_env;
use super::utils::{Emit, blankline, bogosqrt};
use super::{
    Change, DIFF_ALGORITHM_MASK, Env, Error, File, HISTOGRAM_DIFF, IGNORE_BLANK_LINES,
    INDENT_HEURISTIC, NEED_MINIMAL, PATIENCE_DIFF, Params, diff_alg,
};

const MAX_COST_MIN: isize = 256;
const HEUR_MIN_COST: isize = 256;
const LINE_MAX: isize = isize::MAX;
const SNAKE_CNT: isize = 20;
const K_HEUR: isize = 4;

/// A diagonal vector, indexed from `-(nreff2 + 1)`.
struct Diagonals {
    v: Vec<isize>,
    base: isize,
}

impl Index<isize> for Diagonals {
    type Output = isize;

    fn index(&self, d: isize) -> &isize {
        &self.v[(d + self.base) as usize]
    }
}

impl IndexMut<isize> for Diagonals {
    fn index_mut(&mut self, d: isize) -> &mut isize {
        &mut self.v[(d + self.base) as usize]
    }
}

/// Where to split a box, and whether each half needs a minimal diff
/// (`xdpsplit_t`).
#[derive(Default)]
struct Split {
    i1: isize,
    i2: isize,
    min_lo: bool,
    min_hi: bool,
}

/// The state of one Myers diff (`xdalgoenv_t` and the K vectors).
struct Myers {
    /// The class of each line in `reference_index` order.
    ha1: Vec<usize>,
    ha2: Vec<usize>,
    kvdf: Diagonals,
    kvdb: Diagonals,
    mxcost: isize,
}

impl Myers {
    fn new(xdf1: &File, xdf2: &File) -> Self {
        let classes = |xdf: &File| -> Vec<usize> {
            xdf.reference_index
                .iter()
                .map(|&r| xdf.recs[r].class)
                .collect()
        };
        let (n1, n2) = (xdf1.reference_index.len(), xdf2.reference_index.len());
        let ndiags = n1 + n2 + 3;
        let diagonals = || Diagonals {
            v: vec![0; ndiags + 2],
            base: n2 as isize + 1,
        };
        Myers {
            ha1: classes(xdf1),
            ha2: classes(xdf2),
            kvdf: diagonals(),
            kvdb: diagonals(),
            mxcost: (bogosqrt(ndiags as u64) as isize).max(MAX_COST_MIN),
        }
    }

    /// `xdl_split`: find a point on the middle snake of the box from
    /// `(off1, off2)` to `(lim1, lim2)` by searching forward from one corner
    /// and backward from the other, or, when that gets expensive, a good
    /// enough point.
    fn split(
        &mut self,
        off1: isize,
        lim1: isize,
        off2: isize,
        lim2: isize,
        need_min: bool,
    ) -> Split {
        let Myers {
            ha1,
            ha2,
            kvdf,
            kvdb,
            mxcost,
        } = self;
        let eq = |i1: isize, i2: isize| ha1[i1 as usize] == ha2[i2 as usize];
        let (dmin, dmax) = (off1 - lim2, lim1 - off2);
        let (fmid, bmid) = (off1 - off2, lim1 - lim2);
        let odd = (fmid - bmid) & 1 != 0;
        let (mut fmin, mut fmax) = (fmid, fmid);
        let (mut bmin, mut bmax) = (bmid, bmid);
        let mut spl = Split::default();

        kvdf[fmid] = off1;
        kvdb[bmid] = lim1;

        let mut ec = 1;
        loop {
            let mut got_snake = false;

            if fmin > dmin {
                fmin -= 1;
                kvdf[fmin - 1] = -1;
            } else {
                fmin += 1;
            }
            if fmax < dmax {
                fmax += 1;
                kvdf[fmax + 1] = -1;
            } else {
                fmax -= 1;
            }

            for d in (fmin..=fmax).rev().step_by(2) {
                let mut i1 = if kvdf[d - 1] >= kvdf[d + 1] {
                    kvdf[d - 1] + 1
                } else {
                    kvdf[d + 1]
                };
                let prev1 = i1;
                let mut i2 = i1 - d;
                while i1 < lim1 && i2 < lim2 && eq(i1, i2) {
                    i1 += 1;
                    i2 += 1;
                }
                if i1 - prev1 > SNAKE_CNT {
                    got_snake = true;
                }
                kvdf[d] = i1;
                if odd && bmin <= d && d <= bmax && kvdb[d] <= i1 {
                    return Split {
                        i1,
                        i2,
                        min_lo: true,
                        min_hi: true,
                    };
                }
            }

            if bmin > dmin {
                bmin -= 1;
                kvdb[bmin - 1] = LINE_MAX;
            } else {
                bmin += 1;
            }
            if bmax < dmax {
                bmax += 1;
                kvdb[bmax + 1] = LINE_MAX;
            } else {
                bmax -= 1;
            }

            for d in (bmin..=bmax).rev().step_by(2) {
                let mut i1 = if kvdb[d - 1] < kvdb[d + 1] {
                    kvdb[d - 1]
                } else {
                    kvdb[d + 1] - 1
                };
                let prev1 = i1;
                let mut i2 = i1 - d;
                while i1 > off1 && i2 > off2 && eq(i1 - 1, i2 - 1) {
                    i1 -= 1;
                    i2 -= 1;
                }
                if prev1 - i1 > SNAKE_CNT {
                    got_snake = true;
                }
                kvdb[d] = i1;
                if !odd && fmin <= d && d <= fmax && i1 <= kvdf[d] {
                    return Split {
                        i1,
                        i2,
                        min_lo: true,
                        min_hi: true,
                    };
                }
            }

            if need_min {
                ec += 1;
                continue;
            }

            // Past the heuristic threshold, take a diagonal that is far
            // from both corners and ends in a long enough snake.
            if got_snake && ec > HEUR_MIN_COST {
                let mut best = 0;
                for d in (fmin..=fmax).rev().step_by(2) {
                    let dd = (d - fmid).abs();
                    let i1 = kvdf[d];
                    let i2 = i1 - d;
                    let v = (i1 - off1) + (i2 - off2) - dd;
                    if v > K_HEUR * ec
                        && v > best
                        && off1 + SNAKE_CNT <= i1
                        && i1 < lim1
                        && off2 + SNAKE_CNT <= i2
                        && i2 < lim2
                        && (1..=SNAKE_CNT).all(|k| eq(i1 - k, i2 - k))
                    {
                        best = v;
                        spl.i1 = i1;
                        spl.i2 = i2;
                    }
                }
                if best > 0 {
                    spl.min_lo = true;
                    spl.min_hi = false;
                    return spl;
                }

                for d in (bmin..=bmax).rev().step_by(2) {
                    let dd = (d - bmid).abs();
                    let i1 = kvdb[d];
                    let i2 = i1 - d;
                    let v = (lim1 - i1) + (lim2 - i2) - dd;
                    if v > K_HEUR * ec
                        && v > best
                        && off1 < i1
                        && i1 <= lim1 - SNAKE_CNT
                        && off2 < i2
                        && i2 <= lim2 - SNAKE_CNT
                        && (0..SNAKE_CNT).all(|k| eq(i1 + k, i2 + k))
                    {
                        best = v;
                        spl.i1 = i1;
                        spl.i2 = i2;
                    }
                }
                if best > 0 {
                    spl.min_lo = false;
                    spl.min_hi = true;
                    return spl;
                }
            }

            // Enough: take the furthest reaching path.
            if ec >= *mxcost {
                let (mut fbest, mut fbest1) = (-1, -1);
                for d in (fmin..=fmax).rev().step_by(2) {
                    let mut i1 = kvdf[d].min(lim1);
                    let mut i2 = i1 - d;
                    if lim2 < i2 {
                        i1 = lim2 + d;
                        i2 = lim2;
                    }
                    if fbest < i1 + i2 {
                        fbest = i1 + i2;
                        fbest1 = i1;
                    }
                }

                let (mut bbest, mut bbest1) = (LINE_MAX, LINE_MAX);
                for d in (bmin..=bmax).rev().step_by(2) {
                    let mut i1 = off1.max(kvdb[d]);
                    let mut i2 = i1 - d;
                    if i2 < off2 {
                        i1 = off2 + d;
                        i2 = off2;
                    }
                    if i1 + i2 < bbest {
                        bbest = i1 + i2;
                        bbest1 = i1;
                    }
                }

                return if (lim1 + lim2) - bbest < fbest - (off1 + off2) {
                    Split {
                        i1: fbest1,
                        i2: fbest - fbest1,
                        min_lo: true,
                        min_hi: false,
                    }
                } else {
                    Split {
                        i1: bbest1,
                        i2: bbest - bbest1,
                        min_lo: false,
                        min_hi: true,
                    }
                };
            }
            ec += 1;
        }
    }

    /// `xdl_recs_cmp`: mark the changed lines in the box from `(off1,
    /// off2)` to `(lim1, lim2)` of the reference lines, splitting it in two
    /// until one side is empty.
    #[allow(clippy::too_many_arguments)]
    fn recs_cmp(
        &mut self,
        xdf1: &mut File,
        mut off1: isize,
        mut lim1: isize,
        xdf2: &mut File,
        mut off2: isize,
        mut lim2: isize,
        need_min: bool,
    ) {
        let eq = |m: &Myers, i1: isize, i2: isize| m.ha1[i1 as usize] == m.ha2[i2 as usize];
        while off1 < lim1 && off2 < lim2 && eq(self, off1, off2) {
            off1 += 1;
            off2 += 1;
        }
        while off1 < lim1 && off2 < lim2 && eq(self, lim1 - 1, lim2 - 1) {
            lim1 -= 1;
            lim2 -= 1;
        }

        if off1 == lim1 {
            for i in off2..lim2 {
                let line = xdf2.reference_index[i as usize] as isize;
                xdf2.set_changed(line, true);
            }
        } else if off2 == lim2 {
            for i in off1..lim1 {
                let line = xdf1.reference_index[i as usize] as isize;
                xdf1.set_changed(line, true);
            }
        } else {
            let spl = self.split(off1, lim1, off2, lim2, need_min);
            self.recs_cmp(xdf1, off1, spl.i1, xdf2, off2, spl.i2, spl.min_lo);
            self.recs_cmp(xdf1, spl.i1, lim1, xdf2, spl.i2, lim2, spl.min_hi);
        }
    }
}

/// Run Myers' diff on prepared files, marking changed lines.
fn classic_diff(env: &mut Env, need_min: bool) {
    let Env { file1, file2 } = env;
    let mut myers = Myers::new(file1, file2);
    let (n1, n2) = (myers.ha1.len() as isize, myers.ha2.len() as isize);
    myers.recs_cmp(file1, 0, n1, file2, 0, n2, need_min);
}

/// Prepare two files and mark which of their lines are changed
/// (`xdl_do_diff`), with the algorithm `params.flags` chooses.
///
/// # Arguments
///
/// * `data1`: the old file.
/// * `data2`: the new file.
/// * `params`: how to diff.
///
/// # Errors
///
/// Only histogram diff fails; see
/// [`do_histogram_diff`].
pub fn do_diff<'a>(data1: &'a [u8], data2: &'a [u8], params: &Params) -> Result<Env<'a>, Error> {
    let mut env = prepare_env(data1, data2, params.flags);
    match diff_alg(params.flags) {
        PATIENCE_DIFF => do_patience_diff(params, &mut env),
        HISTOGRAM_DIFF => do_histogram_diff(params, &mut env)?,
        _ => classic_diff(&mut env, params.flags & NEED_MINIMAL != 0),
    }
    Ok(env)
}

/// Re-diff `count1` lines of `xdf1` from line `line1` against `count2`
/// lines of `xdf2` from line `line2`, counting from 1, and replace their
/// changed marks with the result (`xdl_fall_back_diff`).
///
/// # Arguments
///
/// * `xdf1`, `xdf2`: the files, as the old and the new one.
/// * `params`: how to diff the ranges, with no algorithm flag, so that
///   the diff is Myers' and cannot fail.
/// * `line1`, `count1`: the range of `xdf1`.
/// * `line2`, `count2`: the range of `xdf2`.
pub(crate) fn fall_back_diff(
    xdf1: &mut File,
    xdf2: &mut File,
    params: &Params,
    (line1, count1): (usize, usize),
    (line2, count2): (usize, usize),
) {
    let range = |xdf: &File, line: usize, count: usize| -> (usize, usize) {
        if count == 0 {
            return (0, 0);
        }
        let first = &xdf.recs[line - 1];
        let last = &xdf.recs[line + count - 2];
        (first.offset, last.offset + last.line.len())
    };
    let (s1, e1) = range(xdf1, line1, count1);
    let (s2, e2) = range(xdf2, line2, count2);
    debug_assert_eq!(diff_alg(params.flags), 0);
    let mut env = prepare_env(&xdf1.data[s1..e1], &xdf2.data[s2..e2], params.flags);
    classic_diff(&mut env, false);
    xdf1.changed_lines_mut()[line1 - 1..][..count1].copy_from_slice(env.file1.changed_lines());
    xdf2.changed_lines_mut()[line2 - 1..][..count2].copy_from_slice(env.file2.changed_lines());
}

/// If a line is indented more than this, [`get_indent`] says this.
const MAX_INDENT: i32 = 200;
/// [`measure_split`] counts at most this many blank lines.
const MAX_BLANKS: i32 = 20;

/// The indentation of `line`, with tabs to multiples of 8 columns and at
/// most [`MAX_INDENT`], or -1 if it is all whitespace.
fn get_indent(line: &[u8]) -> i32 {
    let mut ret = 0;
    for &c in line {
        if !is_space(c) {
            return ret;
        } else if c == b' ' {
            ret += 1;
        } else if c == b'\t' {
            ret += 8 - ret % 8;
        }
        if ret >= MAX_INDENT {
            return MAX_INDENT;
        }
    }
    -1
}

/// What the indent heuristic measures about splitting a file above a line
/// (`struct split_measurement`).
struct SplitMeasurement {
    /// The split is at the end of the file, blank lines aside.
    end_of_file: bool,
    /// The indent of the line after the split, or -1 if it is blank.
    indent: i32,
    /// How many blank lines are just above the split.
    pre_blank: i32,
    /// The indent of the nearest non-blank line above, or -1.
    pre_indent: i32,
    /// How many blank lines follow the line after the split.
    post_blank: i32,
    /// The indent of the nearest non-blank line after those, or -1.
    post_indent: i32,
}

/// `measure_split`: measure splitting `xdf` above line `split`.
fn measure_split(xdf: &File, split: isize) -> SplitMeasurement {
    let nrec = xdf.nrec() as isize;
    let indent_at = |i: isize| get_indent(xdf.recs[i as usize].line);
    let (end_of_file, indent) = if split >= nrec {
        (true, -1)
    } else {
        (false, indent_at(split))
    };

    // The number of blank lines met, and the indent of the line after them.
    let scan = |lines: &mut dyn Iterator<Item = isize>| -> (i32, i32) {
        let mut blank = 0;
        for i in lines {
            let indent = indent_at(i);
            if indent != -1 {
                return (blank, indent);
            }
            blank += 1;
            if blank == MAX_BLANKS {
                return (blank, 0);
            }
        }
        (blank, -1)
    };
    let (pre_blank, pre_indent) = scan(&mut (0..split).rev());
    let (post_blank, post_indent) = scan(&mut (split + 1..nrec));

    SplitMeasurement {
        end_of_file,
        indent,
        pre_blank,
        pre_indent,
        post_blank,
        post_indent,
    }
}

// The weights of the indent heuristic; larger values mean a worse place to
// split. See https://github.com/mhagger/diff-slider-tools.
const START_OF_FILE_PENALTY: i32 = 1;
const END_OF_FILE_PENALTY: i32 = 21;
const TOTAL_BLANK_WEIGHT: i32 = -30;
const POST_BLANK_WEIGHT: i32 = 6;
const RELATIVE_INDENT_PENALTY: i32 = -4;
const RELATIVE_INDENT_WITH_BLANK_PENALTY: i32 = 10;
const RELATIVE_OUTDENT_PENALTY: i32 = 24;
const RELATIVE_OUTDENT_WITH_BLANK_PENALTY: i32 = 17;
const RELATIVE_DEDENT_PENALTY: i32 = 23;
const RELATIVE_DEDENT_WITH_BLANK_PENALTY: i32 = 17;
const INDENT_WEIGHT: i32 = 60;
const INDENT_HEURISTIC_MAX_SLIDING: isize = 100;

/// How bad a split is (`struct split_score`); smaller is better.
#[derive(Clone, Copy, Default)]
struct SplitScore {
    effective_indent: i32,
    penalty: i32,
}

/// `score_add_split`: add the badness of the split `m` to `s`.
fn score_add_split(m: &SplitMeasurement, s: &mut SplitScore) {
    if m.pre_indent == -1 && m.pre_blank == 0 {
        s.penalty += START_OF_FILE_PENALTY;
    }
    if m.end_of_file {
        s.penalty += END_OF_FILE_PENALTY;
    }

    let post_blank = if m.indent == -1 { 1 + m.post_blank } else { 0 };
    let total_blank = m.pre_blank + post_blank;
    s.penalty += TOTAL_BLANK_WEIGHT * total_blank;
    s.penalty += POST_BLANK_WEIGHT * post_blank;

    let indent = if m.indent != -1 {
        m.indent
    } else {
        m.post_indent
    };
    let any_blanks = total_blank != 0;
    s.effective_indent += indent;

    let pick = |with_blank: i32, without: i32| if any_blanks { with_blank } else { without };
    if indent == -1 || m.pre_indent == -1 || indent == m.pre_indent {
    } else if indent > m.pre_indent {
        s.penalty += pick(RELATIVE_INDENT_WITH_BLANK_PENALTY, RELATIVE_INDENT_PENALTY);
    } else if m.post_indent != -1 && m.post_indent > indent {
        s.penalty += pick(
            RELATIVE_OUTDENT_WITH_BLANK_PENALTY,
            RELATIVE_OUTDENT_PENALTY,
        );
    } else {
        s.penalty += pick(RELATIVE_DEDENT_WITH_BLANK_PENALTY, RELATIVE_DEDENT_PENALTY);
    }
}

/// `score_cmp`: negative if `s1` is better than `s2`.
fn score_cmp(s1: &SplitScore, s2: &SplitScore) -> i32 {
    let cmp_indents = s1.effective_indent.cmp(&s2.effective_indent) as i32;
    INDENT_WEIGHT * cmp_indents + (s1.penalty - s2.penalty)
}

/// A run of changed lines, `start..end`, possibly empty: there is one
/// before every unchanged line and one at the end (`struct xdlgroup`).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Group {
    start: isize,
    end: isize,
}

impl Group {
    /// `group_init`: the first group of `xdf`.
    fn first(xdf: &File) -> Self {
        let mut end = 0;
        while xdf.changed(end) {
            end += 1;
        }
        Group { start: 0, end }
    }

    /// `group_next`: move to the next group, or `None` at the end.
    fn next(&mut self, xdf: &File) -> Option<()> {
        if self.end == xdf.nrec() as isize {
            return None;
        }
        self.start = self.end + 1;
        self.end = self.start;
        while xdf.changed(self.end) {
            self.end += 1;
        }
        Some(())
    }

    /// `group_previous`: move to the previous group, or `None` at the
    /// start.
    fn previous(&mut self, xdf: &File) -> Option<()> {
        if self.start == 0 {
            return None;
        }
        self.end = self.start - 1;
        self.start = self.end;
        while xdf.changed(self.start - 1) {
            self.start -= 1;
        }
        Some(())
    }

    fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// `group_slide_down`: move the group down a line if its first line
    /// equals the line after it, joining any group it meets.
    fn slide_down(&mut self, xdf: &mut File) -> Option<()> {
        let (start, end) = (self.start as usize, self.end as usize);
        if end >= xdf.nrec() || xdf.recs[start].class != xdf.recs[end].class {
            return None;
        }
        xdf.set_changed(self.start, false);
        xdf.set_changed(self.end, true);
        self.start += 1;
        self.end += 1;
        while xdf.changed(self.end) {
            self.end += 1;
        }
        Some(())
    }

    /// `group_slide_up`: move the group up a line if its last line equals
    /// the line before it, joining any group it meets.
    fn slide_up(&mut self, xdf: &mut File) -> Option<()> {
        if self.start == 0
            || xdf.recs[self.start as usize - 1].class != xdf.recs[self.end as usize - 1].class
        {
            return None;
        }
        self.start -= 1;
        self.end -= 1;
        xdf.set_changed(self.start, true);
        xdf.set_changed(self.end, false);
        while xdf.changed(self.start - 1) {
            self.start -= 1;
        }
        Some(())
    }
}

/// Slide each group of changed lines of `xdf` to the best place it can go,
/// keeping the groups of `xdfo`, the other file, in step
/// (`xdl_change_compact`).
///
/// A group is moved down as far as it goes, then back up to line up with a
/// change in the other file if it can, otherwise to the place the indent
/// heuristic likes best if `flags` has [`INDENT_HEURISTIC`]. For histogram
/// diff, a group that grew is diffed again against its counterpart.
///
/// # Arguments
///
/// * `xdf`: the file whose changes to move.
/// * `xdfo`: the other file.
/// * `flags`: diff flags.
pub fn change_compact(xdf: &mut File, xdfo: &mut File, flags: u64) {
    const SYNC: &str = "group sync broken";
    let mut g = Group::first(xdf);
    let mut go = Group::first(xdfo);

    loop {
        if !g.is_empty() {
            let g_orig = g;
            let mut earliest_end;
            let mut end_matching_other;
            loop {
                let groupsize = g.end - g.start;
                end_matching_other = -1;

                while g.slide_up(xdf).is_some() {
                    go.previous(xdfo).expect(SYNC);
                }
                earliest_end = g.end;
                if !go.is_empty() {
                    end_matching_other = g.end;
                }

                while g.slide_down(xdf).is_some() {
                    go.next(xdfo).expect(SYNC);
                    if !go.is_empty() {
                        end_matching_other = g.end;
                    }
                }
                if groupsize == g.end - g.start {
                    break;
                }
            }

            let groupsize = g.end - g.start;
            if g.end == earliest_end {
                // It cannot move.
            } else if end_matching_other != -1 {
                while go.is_empty() {
                    g.slide_up(xdf).expect("match disappeared");
                    go.previous(xdfo).expect(SYNC);
                }
            } else if flags & INDENT_HEURISTIC != 0 {
                let mut shift = earliest_end
                    .max(g.end - groupsize - 1)
                    .max(g.end - INDENT_HEURISTIC_MAX_SLIDING);
                let mut best: Option<(isize, SplitScore)> = None;
                while shift <= g.end {
                    let mut score = SplitScore::default();
                    score_add_split(&measure_split(xdf, shift), &mut score);
                    score_add_split(&measure_split(xdf, shift - groupsize), &mut score);
                    if best.is_none_or(|(_, b)| score_cmp(&score, &b) <= 0) {
                        best = Some((shift, score));
                    }
                    shift += 1;
                }
                let best_shift = best.map_or(-1, |(s, _)| s);
                while g.end > best_shift {
                    g.slide_up(xdf).expect("best shift unreached");
                    go.previous(xdfo).expect(SYNC);
                }
            }

            // Groups that merged while sliding can have lines in common
            // with the other side, which histogram diff can find.
            if !go.is_empty() && diff_alg(flags) == HISTOGRAM_DIFF && g != g_orig {
                let params = Params {
                    flags: flags & !DIFF_ALGORITHM_MASK,
                    ..Params::default()
                };
                fall_back_diff(
                    xdf,
                    xdfo,
                    &params,
                    (g.start as usize + 1, (g.end - g.start) as usize),
                    (go.start as usize + 1, (go.end - go.start) as usize),
                );
            }
        }

        if g.next(xdf).is_none() {
            break;
        }
        go.next(xdfo).expect(SYNC);
    }
    assert!(go.next(xdfo).is_none(), "{SYNC} at end of file");
}

/// The changes between the files of `env`, first to last, from their
/// changed lines (`xdl_build_script`).
///
/// # Arguments
///
/// * `env`: the diffed files.
pub fn build_script(env: &Env) -> Vec<Change> {
    let (f1, f2) = (&env.file1, &env.file2);
    let mut script = Vec::new();
    let (mut i1, mut i2) = (f1.nrec() as isize, f2.nrec() as isize);
    while i1 >= 0 || i2 >= 0 {
        if f1.changed(i1 - 1) || f2.changed(i2 - 1) {
            let (l1, l2) = (i1, i2);
            while f1.changed(i1 - 1) {
                i1 -= 1;
            }
            while f2.changed(i2 - 1) {
                i2 -= 1;
            }
            script.push(Change {
                i1,
                i2,
                chg1: l1 - i1,
                chg2: l2 - i2,
                ignore: false,
            });
        }
        i1 -= 1;
        i2 -= 1;
    }
    script.reverse();
    script
}

/// Whether `test` holds for every line of `change` in both files.
fn all_lines(change: &Change, env: &Env, test: impl Fn(&[u8]) -> bool) -> bool {
    let recs1 = &env.file1.recs[change.i1 as usize..(change.i1 + change.chg1) as usize];
    let recs2 = &env.file2.recs[change.i2 as usize..(change.i2 + change.chg2) as usize];
    recs1.iter().chain(recs2).all(|r| test(r.line))
}

/// Mark the changes whose lines are all blank as ignored
/// (`xdl_mark_ignorable_lines`), for `IGNORE_BLANK_LINES`.
///
/// # Arguments
///
/// * `script`: the changes, from [`build_script`].
/// * `env`: the diffed files.
/// * `flags`: diff flags, for what [`blankline`] counts as blank.
pub fn mark_ignorable_lines(script: &mut [Change], env: &Env, flags: u64) {
    for change in script {
        change.ignore = all_lines(change, env, |line| blankline(line, flags));
    }
}

/// Mark the changes whose lines all pass one of `params.ignore_regex` as
/// ignored, keeping changes already ignored (`xdl_mark_ignorable_regex`).
///
/// # Arguments
///
/// * `script`: the changes, from [`build_script`].
/// * `env`: the diffed files.
/// * `params`: the filters, in `ignore_regex`.
pub fn mark_ignorable_regex(script: &mut [Change], env: &Env, params: &Params) {
    for change in script.iter_mut().filter(|c| !c.ignore) {
        change.ignore = all_lines(change, env, |line| {
            params.ignore_regex.iter().any(|f| f(line))
        });
    }
}

/// Why [`diff`] or [`diff_hunks`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffError<E> {
    /// The diff itself failed.
    Diff(Error),
    /// The output callback failed.
    Emit(E),
}

impl<E: std::fmt::Display> std::fmt::Display for DiffError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiffError::Diff(e) => e.fmt(f),
            DiffError::Emit(e) => e.fmt(f),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for DiffError<E> {}

/// Diff, slide the changes into place, and mark the ignorable ones: the
/// part of `xdl_diff` before the output.
fn script<'a>(
    data1: &'a [u8],
    data2: &'a [u8],
    params: &Params,
) -> Result<(Env<'a>, Vec<Change>), Error> {
    let mut env = do_diff(data1, data2, params)?;
    let Env { file1, file2 } = &mut env;
    change_compact(file1, file2, params.flags);
    change_compact(file2, file1, params.flags);
    let mut script = build_script(&env);
    if params.flags & IGNORE_BLANK_LINES != 0 {
        mark_ignorable_lines(&mut script, &env, params.flags);
    }
    if !params.ignore_regex.is_empty() {
        mark_ignorable_regex(&mut script, &env, params);
    }
    Ok((env, script))
}

/// Diff two files and write the result as unified diff hunks to `ecb`
/// (`xdl_diff` with no `hunk_func`).
///
/// # Arguments
///
/// * `data1`: the old file.
/// * `data2`: the new file.
/// * `params`: how to diff.
/// * `conf`: how to write the hunks.
/// * `ecb`: where they go.
///
/// # Errors
///
/// [`DiffError::Diff`] if the diff fails, [`DiffError::Emit`] with the first
/// error from `ecb`.
pub fn diff<E: Emit + ?Sized>(
    data1: &[u8],
    data2: &[u8],
    params: &Params,
    conf: &EmitConf,
    ecb: &mut E,
) -> Result<(), DiffError<E::Error>> {
    let (env, script) = script(data1, data2, params).map_err(DiffError::Diff)?;
    emit_diff(&env, &script, ecb, conf).map_err(DiffError::Emit)
}

/// Diff two files and pass the range of each hunk to `hunk_func`, as
/// `(start1, count1, start2, count2)` with lines counted from 0, without
/// context (`xdl_diff` with a `hunk_func`, `xdl_call_hunk_func`).
///
/// # Arguments
///
/// * `data1`: the old file.
/// * `data2`: the new file.
/// * `params`: how to diff.
/// * `conf`: the context lengths, which decide what joins into a hunk.
/// * `hunk_func`: gets each hunk.
///
/// # Errors
///
/// [`DiffError::Diff`] if the diff fails, [`DiffError::Emit`] with the first
/// error from `hunk_func`.
pub fn diff_hunks<E>(
    data1: &[u8],
    data2: &[u8],
    params: &Params,
    conf: &EmitConf,
    mut hunk_func: impl FnMut(isize, isize, isize, isize) -> Result<(), E>,
) -> Result<(), DiffError<E>> {
    let (_, script) = script(data1, data2, params).map_err(DiffError::Diff)?;
    let mut next = 0;
    while let Some((first, last)) = get_hunk(&script, next, conf) {
        let (a, z) = (&script[first], &script[last]);
        hunk_func(a.i1, z.i1 + z.chg1 - a.i1, a.i2, z.i2 + z.chg2 - a.i2)
            .map_err(DiffError::Emit)?;
        next = last + 1;
    }
    Ok(())
}
