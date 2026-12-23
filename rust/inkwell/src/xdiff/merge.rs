//! Three-way merges, from `git/xdiff/xmerge.c`.
//!
//! Both sides are diffed against their common ancestor, their changes are
//! walked together, overlapping changes become conflicts, and the result
//! is written with conflict markers.

use super::diffi::{build_script, change_compact, do_diff};
use super::utils::recmatch;
use super::{Change, Env, Error, File, Params};

/// `DEFAULT_CONFLICT_MARKER_SIZE`: the length of `<<<<<<<` and the other
/// markers.
pub const DEFAULT_CONFLICT_MARKER_SIZE: usize = 7;

/// How hard to look for changes that do not conflict (`XDL_MERGE_*`
/// levels).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// `XDL_MERGE_MINIMAL`: overlapping changes conflict.
    #[default]
    Minimal,
    /// `XDL_MERGE_EAGER`: overlapping changes conflict unless they are the
    /// same.
    Eager,
    /// `XDL_MERGE_ZEALOUS`: diff the two sides of each conflict to shrink
    /// it, and join conflicts separated by at most 3 lines.
    Zealous,
    /// `XDL_MERGE_ZEALOUS_ALNUM`: as [`Zealous`](Self::Zealous), and also
    /// join conflicts separated by lines with no letter or digit.
    ZealousAlnum,
}

/// Which side a conflict takes instead of conflict markers
/// (`XDL_MERGE_FAVOR_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Favor {
    /// `XDL_MERGE_FAVOR_OURS`: the first side.
    Ours = 1,
    /// `XDL_MERGE_FAVOR_THEIRS`: the second side.
    Theirs = 2,
    /// `XDL_MERGE_FAVOR_UNION`: the first side, then the second.
    Union = 3,
}

/// How conflicts are shown (`XDL_MERGE_DIFF3`, `XDL_MERGE_ZEALOUS_DIFF3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// The two sides only.
    #[default]
    Merge,
    /// `XDL_MERGE_DIFF3`: also the ancestor's lines, after `|||||||`.
    /// The level is at most [`Level::Eager`].
    Diff3,
    /// `XDL_MERGE_ZEALOUS_DIFF3`: as [`Diff3`](Self::Diff3), with lines
    /// both sides share at the start and end of a conflict moved out of
    /// it.
    ZealousDiff3,
}

/// How to merge (`xmparam_t`).
#[derive(Clone, Copy, Default)]
pub struct MergeParams<'p> {
    /// How to diff each side against the ancestor.
    pub params: Params<'p>,
    /// The length of the conflict markers; 0 means
    /// [`DEFAULT_CONFLICT_MARKER_SIZE`].
    pub marker_size: usize,
    /// How hard to look for changes that do not conflict.
    pub level: Level,
    /// Which side conflicts take, or `None` for conflict markers.
    pub favor: Option<Favor>,
    /// How conflicts are shown.
    pub style: Style,
    /// The ancestor's name, after `|||||||` (`ancestor`).
    pub ancestor: Option<&'p [u8]>,
    /// The first side's name, after `<<<<<<<` (`file1`).
    pub file1: Option<&'p [u8]>,
    /// The second side's name, after `>>>>>>>` (`file2`).
    pub file2: Option<&'p [u8]>,
}

/// The result of [`merge`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    /// The merged file.
    pub result: Vec<u8>,
    /// How many conflicts it has; 0 when a side is favored.
    pub conflicts: usize,
}

/// `mode` of a merge hunk: a conflict.
const CONFLICT: u8 = 0;
/// The first side's change.
const TAKE_FIRST: u8 = 1;
/// The second side's change.
const TAKE_SECOND: u8 = 2;
/// A conflict whose sides turned out to be the same: neither is written
/// over the first side's lines.
const IDENTICAL: u8 = 4;

/// One hunk of the merge (`xdmerge_t`). `i0`/`chg0` are lines of the
/// ancestor; `i1`/`chg1` and `i2`/`chg2` the same region in each side.
#[derive(Clone, Copy, Debug)]
struct Hunk {
    mode: u8,
    i0: isize,
    chg0: isize,
    i1: isize,
    chg1: isize,
    i2: isize,
    chg2: isize,
}

/// `xdl_append_merge`: add a hunk, joining it to the last one if they
/// overlap in either side; a join of different modes is a conflict.
fn append_merge(hunks: &mut Vec<Hunk>, h: Hunk) {
    if let Some(m) = hunks.last_mut()
        && (h.i1 <= m.i1 + m.chg1 || h.i2 <= m.i2 + m.chg2)
    {
        if h.mode != m.mode {
            m.mode = CONFLICT;
        }
        m.chg0 = h.i0 + h.chg0 - m.i0;
        m.chg1 = h.i1 + h.chg1 - m.i1;
        m.chg2 = h.i2 + h.chg2 - m.i2;
        return;
    }
    hunks.push(h);
}

/// `xdl_merge_cmp_lines`: whether `count` lines of each side, from `i1`
/// and `i2`, are equal under `flags`.
fn same_lines(xe1: &Env, i1: isize, xe2: &Env, i2: isize, count: isize, flags: u64) -> bool {
    let recs1 = &xe1.file2.recs[i1 as usize..][..count as usize];
    let recs2 = &xe2.file2.recs[i2 as usize..][..count as usize];
    recs1
        .iter()
        .zip(recs2)
        .all(|(a, b)| recmatch(a.line, b.line, flags))
}

/// `xdl_recs_copy_0`: append `count` lines of `xdf` from `i`, and, with
/// `add_nl`, a newline if the last has none.
fn recs_copy(out: &mut Vec<u8>, xdf: &File, i: isize, count: isize, needs_cr: bool, add_nl: bool) {
    if count < 1 {
        return;
    }
    let recs = &xdf.recs[i as usize..(i + count) as usize];
    recs.iter().for_each(|r| out.extend_from_slice(r.line));
    if add_nl && recs[recs.len() - 1].line.last() != Some(&b'\n') {
        if needs_cr {
            out.push(b'\r');
        }
        out.push(b'\n');
    }
}

/// `is_eol_crlf`: whether line `i` ends in CR LF (for a last line without
/// a newline, the line before it), or `None` if that cannot be told.
fn is_eol_crlf(xdf: &File, i: isize) -> Option<bool> {
    let nrec = xdf.nrec() as isize;
    let crlf = |i: isize| {
        let line = xdf.recs[i as usize].line;
        line.len() > 1 && line[line.len() - 2] == b'\r'
    };
    if i < nrec - 1 {
        return Some(crlf(i));
    }
    if nrec == 0 {
        return None;
    }
    if xdf.recs[i as usize].line.last() == Some(&b'\n') {
        return Some(crlf(i));
    }
    if i == 0 {
        return None;
    }
    Some(crlf(i - 1))
}

/// `is_cr_needed`: whether lines added for a hunk end in CR LF. The line
/// before the hunk in the first side decides, unless it cannot tell or
/// says CR LF; then the second side's, then the ancestor's first line.
/// LF if the last one asked cannot tell.
fn is_cr_needed(xe1: &Env, xe2: &Env, m: &Hunk) -> bool {
    let before = |i: isize| if i > 0 { i - 1 } else { 0 };
    let mut needs_cr = is_eol_crlf(&xe1.file2, before(m.i1));
    if needs_cr != Some(false) {
        needs_cr = is_eol_crlf(&xe2.file2, before(m.i2));
    }
    if needs_cr != Some(false) {
        needs_cr = is_eol_crlf(&xe1.file1, 0);
    }
    needs_cr == Some(true)
}

/// The names and marker length for conflict hunks.
struct Markers<'p> {
    size: usize,
    name1: Option<&'p [u8]>,
    name2: Option<&'p [u8]>,
    name3: Option<&'p [u8]>,
    style: Style,
}

impl Markers<'_> {
    /// One marker line: `size` copies of `c`, then ` name` if there is a
    /// name, then the line end.
    fn line(&self, out: &mut Vec<u8>, c: u8, name: Option<&[u8]>, needs_cr: bool) {
        out.resize(out.len() + self.size, c);
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            out.push(b' ');
            out.extend_from_slice(name);
        }
        if needs_cr {
            out.push(b'\r');
        }
        out.push(b'\n');
    }
}

/// `fill_conflict_hunk`: the lines from `i` to the conflict `m`, then the
/// conflict with its markers.
fn fill_conflict_hunk(
    out: &mut Vec<u8>,
    xe1: &Env,
    xe2: &Env,
    markers: &Markers,
    i: isize,
    m: &Hunk,
) {
    let needs_cr = is_cr_needed(xe1, xe2, m);
    recs_copy(out, &xe1.file2, i, m.i1 - i, false, false);
    markers.line(out, b'<', markers.name1, needs_cr);
    recs_copy(out, &xe1.file2, m.i1, m.chg1, needs_cr, true);
    if markers.style != Style::Merge {
        markers.line(out, b'|', markers.name3, needs_cr);
        recs_copy(out, &xe1.file1, m.i0, m.chg0, needs_cr, true);
    }
    markers.line(out, b'=', None, needs_cr);
    recs_copy(out, &xe2.file2, m.i2, m.chg2, needs_cr, true);
    markers.line(out, b'>', markers.name2, needs_cr);
}

/// `xdl_fill_merge_buffer`: write the merge, taking the first side between
/// hunks. A favored side replaces each conflict's mode.
fn fill_merge_buffer(
    xe1: &Env,
    xe2: &Env,
    hunks: &mut [Hunk],
    markers: &Markers,
    favor: Option<Favor>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    for m in hunks.iter_mut() {
        if let Some(favor) = favor
            && m.mode == CONFLICT
        {
            m.mode = favor as u8;
        }
        if m.mode == CONFLICT {
            fill_conflict_hunk(&mut out, xe1, xe2, markers, i, m);
        } else if m.mode & (TAKE_FIRST | TAKE_SECOND) != 0 {
            recs_copy(&mut out, &xe1.file2, i, m.i1 - i, false, false);
            if m.mode & TAKE_FIRST != 0 {
                let needs_cr = is_cr_needed(xe1, xe2, m);
                recs_copy(
                    &mut out,
                    &xe1.file2,
                    m.i1,
                    m.chg1,
                    needs_cr,
                    m.mode & TAKE_SECOND != 0,
                );
            }
            if m.mode & TAKE_SECOND != 0 {
                recs_copy(&mut out, &xe2.file2, m.i2, m.chg2, false, false);
            }
        } else {
            continue;
        }
        i = m.i1 + m.chg1;
    }
    let nrec = xe1.file2.nrec() as isize;
    recs_copy(&mut out, &xe1.file2, i, nrec - i, false, false);
    out
}

/// `xdl_refine_zdiff3_conflicts`: move the lines both sides share at the
/// start and end of each conflict out of it.
fn refine_zdiff3_conflicts(xe1: &Env, xe2: &Env, hunks: &mut [Hunk], flags: u64) {
    let (rec1, rec2) = (&xe1.file2.recs, &xe2.file2.recs);
    let same = |a: isize, b: isize| recmatch(rec1[a as usize].line, rec2[b as usize].line, flags);
    for m in hunks.iter_mut().filter(|m| m.mode == CONFLICT) {
        while m.chg1 != 0 && m.chg2 != 0 && same(m.i1, m.i2) {
            m.chg1 -= 1;
            m.chg2 -= 1;
            m.i1 += 1;
            m.i2 += 1;
        }
        while m.chg1 != 0 && m.chg2 != 0 && same(m.i1 + m.chg1 - 1, m.i2 + m.chg2 - 1) {
            m.chg1 -= 1;
            m.chg2 -= 1;
        }
    }
}

/// The bytes of `count` lines of `xdf` from `i`.
fn lines_of<'a>(xdf: &File<'a>, i: isize, count: isize) -> &'a [u8] {
    let first = &xdf.recs[i as usize];
    let last = &xdf.recs[(i + count - 1) as usize];
    &xdf.data[first.offset..last.offset + last.line.len()]
}

/// `xdl_refine_conflicts`: diff the two sides of each conflict and replace
/// it by one conflict per change found; a conflict with no change is
/// marked [`IDENTICAL`].
fn refine_conflicts(
    xe1: &Env,
    xe2: &Env,
    hunks: &mut Vec<Hunk>,
    params: &Params,
) -> Result<(), Error> {
    let mut k = 0;
    while k < hunks.len() {
        let m = hunks[k];
        k += 1;
        if m.mode != CONFLICT || m.chg1 == 0 || m.chg2 == 0 {
            continue;
        }
        let t1 = lines_of(&xe1.file2, m.i1, m.chg1);
        let t2 = lines_of(&xe2.file2, m.i2, m.chg2);
        let mut xe = do_diff(t1, t2, params)?;
        let Env { file1, file2 } = &mut xe;
        change_compact(file1, file2, params.flags);
        change_compact(file2, file1, params.flags);
        let script = build_script(&xe);
        if script.is_empty() {
            hunks[k - 1].mode = IDENTICAL;
            continue;
        }
        let refined = script.iter().map(|x: &Change| Hunk {
            mode: CONFLICT,
            i1: x.i1 + m.i1,
            chg1: x.chg1,
            i2: x.i2 + m.i2,
            chg2: x.chg2,
            ..m
        });
        let n = script.len();
        hunks.splice(k - 1..k, refined);
        k += n - 1;
    }
    Ok(())
}

/// `lines_contain_alnum`: whether a letter or digit is in `chg` lines of
/// the first side from `i`.
fn lines_contain_alnum(xe: &Env, i: isize, chg: isize) -> bool {
    xe.file2.recs[i as usize..(i + chg) as usize]
        .iter()
        .any(|r| r.line.iter().any(u8::is_ascii_alphanumeric))
}

/// `xdl_simplify_non_conflicts`: join conflicts separated by at most 3
/// lines, or, with `simplify_if_no_alnum`, by lines with no letter or
/// digit, taking the lines between into the conflict
/// (`xdl_merge_two_conflicts`).
fn simplify_non_conflicts(xe1: &Env, hunks: &mut Vec<Hunk>, simplify_if_no_alnum: bool) {
    let mut k = 0;
    while k + 1 < hunks.len() {
        let (m, next) = (hunks[k], hunks[k + 1]);
        let (begin, end) = (m.i1 + m.chg1, next.i1);
        if m.mode != CONFLICT
            || next.mode != CONFLICT
            || (end - begin > 3
                && (!simplify_if_no_alnum || lines_contain_alnum(xe1, begin, end - begin)))
        {
            k += 1;
        } else {
            let m = &mut hunks[k];
            m.chg1 = next.i1 + next.chg1 - m.i1;
            m.chg2 = next.i2 + next.chg2 - m.i2;
            hunks.remove(k + 1);
        }
    }
}

/// `xdl_do_merge`: walk both edit scripts together into merge hunks, refine
/// the conflicts as the level and style ask, and write the result.
fn do_merge(
    xe1: &Env,
    script1: &[Change],
    xe2: &Env,
    script2: &[Change],
    xmp: &MergeParams,
) -> Result<Merged, Error> {
    let flags = xmp.params.flags;
    let mut level = xmp.level;
    if xmp.style != Style::Merge {
        level = level.min(Level::Eager);
    }

    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut a, mut b) = (0, 0);
    while a < script1.len() && b < script2.len() {
        let (x1, x2) = (&script1[a], &script2[b]);
        if x1.i1 + x1.chg1 < x2.i1 {
            append_merge(
                &mut hunks,
                Hunk {
                    mode: TAKE_FIRST,
                    i0: x1.i1,
                    chg0: x1.chg1,
                    i1: x1.i2,
                    chg1: x1.chg2,
                    i2: x2.i2 - x2.i1 + x1.i1,
                    chg2: x1.chg1,
                },
            );
            a += 1;
            continue;
        }
        if x2.i1 + x2.chg1 < x1.i1 {
            append_merge(
                &mut hunks,
                Hunk {
                    mode: TAKE_SECOND,
                    i0: x2.i1,
                    chg0: x2.chg1,
                    i1: x1.i2 - x1.i1 + x2.i1,
                    chg1: x2.chg1,
                    i2: x2.i2,
                    chg2: x2.chg2,
                },
            );
            b += 1;
            continue;
        }
        if level == Level::Minimal
            || x1.i1 != x2.i1
            || x1.chg1 != x2.chg1
            || x1.chg2 != x2.chg2
            || !same_lines(xe1, x1.i2, xe2, x2.i2, x1.chg2, flags)
        {
            let off = x1.i1 - x2.i1;
            let ffo = off + x1.chg1 - x2.chg1;
            let (mut i0, mut i1, mut i2) = (x1.i1, x1.i2, x2.i2);
            if off > 0 {
                i0 -= off;
                i1 -= off;
            } else {
                i2 += off;
            }
            let mut chg0 = x1.i1 + x1.chg1 - i0;
            let mut chg1 = x1.i2 + x1.chg2 - i1;
            let mut chg2 = x2.i2 + x2.chg2 - i2;
            if ffo < 0 {
                chg0 -= ffo;
                chg1 -= ffo;
            } else {
                chg2 += ffo;
            }
            append_merge(
                &mut hunks,
                Hunk {
                    mode: CONFLICT,
                    i0,
                    chg0,
                    i1,
                    chg1,
                    i2,
                    chg2,
                },
            );
        }
        let end1 = x1.i1 + x1.chg1;
        let end2 = x2.i1 + x2.chg1;
        if end1 >= end2 {
            b += 1;
        }
        if end2 >= end1 {
            a += 1;
        }
    }
    let shift = |xe: &Env| xe.file2.nrec() as isize - xe.file1.nrec() as isize;
    for x1 in &script1[a..] {
        append_merge(
            &mut hunks,
            Hunk {
                mode: TAKE_FIRST,
                i0: x1.i1,
                chg0: x1.chg1,
                i1: x1.i2,
                chg1: x1.chg2,
                i2: x1.i1 + shift(xe2),
                chg2: x1.chg1,
            },
        );
    }
    for x2 in &script2[b..] {
        append_merge(
            &mut hunks,
            Hunk {
                mode: TAKE_SECOND,
                i0: x2.i1,
                chg0: x2.chg1,
                i1: x2.i1 + shift(xe1),
                chg1: x2.chg1,
                i2: x2.i2,
                chg2: x2.chg2,
            },
        );
    }

    if xmp.style == Style::ZealousDiff3 {
        refine_zdiff3_conflicts(xe1, xe2, &mut hunks, flags);
    } else if Level::Zealous <= level {
        refine_conflicts(xe1, xe2, &mut hunks, &xmp.params)?;
        simplify_non_conflicts(xe1, &mut hunks, Level::Zealous < level);
    }

    let markers = Markers {
        size: if xmp.marker_size == 0 {
            DEFAULT_CONFLICT_MARKER_SIZE
        } else {
            xmp.marker_size
        },
        name1: xmp.file1,
        name2: xmp.file2,
        name3: xmp.ancestor,
        style: xmp.style,
    };
    let result = fill_merge_buffer(xe1, xe2, &mut hunks, &markers, xmp.favor);
    let conflicts = hunks.iter().filter(|m| m.mode == CONFLICT).count();
    Ok(Merged { result, conflicts })
}

/// Merge the changes from `orig` to `mf1` and from `orig` to `mf2`
/// (`xdl_merge`).
///
/// If a side has no changes, the result is the other side. Otherwise
/// changes that overlap are conflicts, written between markers unless
/// `xmp.favor` picks a side:
///
/// ```text
/// <<<<<<< file1
/// the first side's lines
/// ||||||| ancestor        (Diff3 and ZealousDiff3 styles)
/// the ancestor's lines
/// =======
/// the second side's lines
/// >>>>>>> file2
/// ```
///
/// Marker lines and a missing final newline inside a conflict end in CR LF
/// if the lines around the conflict do.
///
/// # Arguments
///
/// * `orig`: the common ancestor.
/// * `mf1`: the first side ("ours").
/// * `mf2`: the second side ("theirs").
/// * `xmp`: how to diff and merge.
///
/// # Errors
///
/// Only when a diff fails, as histogram diff can; see
/// [`do_histogram_diff`](super::histogram::do_histogram_diff).
pub fn merge(orig: &[u8], mf1: &[u8], mf2: &[u8], xmp: &MergeParams) -> Result<Merged, Error> {
    let flags = xmp.params.flags;
    let mut xe1 = do_diff(orig, mf1, &xmp.params)?;
    let mut xe2 = do_diff(orig, mf2, &xmp.params)?;
    let script = |xe: &mut Env| {
        let Env { file1, file2 } = xe;
        change_compact(file1, file2, flags);
        change_compact(file2, file1, flags);
        build_script(xe)
    };
    let script1 = script(&mut xe1);
    let script2 = script(&mut xe2);

    let unchanged = |result: &[u8]| Merged {
        result: result.to_vec(),
        conflicts: 0,
    };
    if script1.is_empty() {
        Ok(unchanged(mf2))
    } else if script2.is_empty() {
        Ok(unchanged(mf1))
    } else {
        do_merge(&xe1, &script1, &xe2, &script2, xmp)
    }
}
