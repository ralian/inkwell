//! Splitting files into classified lines and trimming the problem, from
//! `git/xdiff/xprepare.c` and `git/xdiff/xprepare.h`.

use std::collections::HashMap;

use super::utils::{bogosqrt, guess_lines, hash_record, recmatch};
use super::{Env, File, HISTOGRAM_DIFF, NEED_MINIMAL, PATIENCE_DIFF, Record, diff_alg};

const KPDIS_RUN: isize = 4;
const MAX_EQLIMIT: isize = 1024;
const SIMSCAN_WINDOW: isize = 100;
const GUESS_NLINES1: usize = 256;
const GUESS_NLINES2: usize = 20;

/// One equivalence class of lines (`xdlclass_t`).
struct Class<'a> {
    /// The first line seen in the class.
    line: &'a [u8],
    /// How many lines of the old file (`len1`) and the new file (`len2`)
    /// are in the class.
    len1: isize,
    len2: isize,
}

/// Assigns each line its class (`xdlclassifier_t`).
///
/// Git chains the classes of each hash bucket, newest first, and takes the
/// first one whose hash is equal and whose line [`recmatch`]es. Here the
/// classes of each hash are listed oldest first and searched from the end,
/// which visits the same candidates in the same order.
struct Classifier<'a> {
    flags: u64,
    classes: Vec<Class<'a>>,
    by_hash: HashMap<u64, Vec<usize>>,
}

impl<'a> Classifier<'a> {
    fn new(size: usize, flags: u64) -> Self {
        Classifier {
            flags,
            classes: Vec::with_capacity(size),
            by_hash: HashMap::with_capacity(size),
        }
    }

    /// `xdl_classify_record`: the class of `line`, counted for `pass` 1
    /// (the old file) or 2 (the new file).
    fn classify(&mut self, pass: u8, line: &'a [u8], hash: u64) -> usize {
        let candidates = self.by_hash.entry(hash).or_default();
        let found = candidates
            .iter()
            .rev()
            .copied()
            .find(|&c| recmatch(self.classes[c].line, line, self.flags));
        let idx = found.unwrap_or_else(|| {
            let idx = self.classes.len();
            self.classes.push(Class {
                line,
                len1: 0,
                len2: 0,
            });
            candidates.push(idx);
            idx
        });
        let class = &mut self.classes[idx];
        if pass == 1 {
            class.len1 += 1;
        } else {
            class.len2 += 1;
        }
        idx
    }
}

/// `xdl_prepare_ctx`: split `data` into lines and classify them.
fn prepare_ctx<'a>(
    pass: u8,
    data: &'a [u8],
    narec: usize,
    flags: u64,
    cf: &mut Classifier<'a>,
) -> File<'a> {
    let mut recs = Vec::with_capacity(narec);
    let mut offset = 0;
    while offset < data.len() {
        let (hash, len) = hash_record(&data[offset..], flags);
        let line = &data[offset..offset + len];
        recs.push(Record {
            line,
            offset,
            class: cf.classify(pass, line, hash),
        });
        offset += len;
    }
    let nrec = recs.len();
    File {
        data,
        recs,
        dstart: 0,
        dend: nrec as isize - 1,
        changed: vec![false; nrec + 2],
        reference_index: Vec::new(),
    }
}

/// What [`cleanup_records`] does with a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    /// No line of the other file matches: it is changed.
    Discard,
    /// Few lines of the other file match: let the diff decide.
    Keep,
    /// Many lines of the other file match: discard it if it sits among
    /// discarded lines.
    Investigate,
}

/// `xdl_clean_mmatch`: whether the line at `i`, which has many matches,
/// is in a run of lines that mostly have none.
fn clean_mmatch(action: &[Action], i: isize, len: isize) -> bool {
    let s = (i - SIMSCAN_WINDOW).max(0);
    let e = (i + SIMSCAN_WINDOW).min(len - 1);
    let run = |range: &mut dyn Iterator<Item = isize>| -> (isize, isize) {
        let mut dis = 0;
        let mut pdis = 1;
        for j in range {
            match action[j as usize] {
                Action::Discard => dis += 1,
                Action::Investigate => pdis += 1,
                Action::Keep => break,
            }
        }
        (dis, pdis)
    };

    let (rdis0, rpdis0) = run(&mut (s..i).rev());
    if rdis0 == 0 {
        return false;
    }
    let (rdis1, rpdis1) = run(&mut (i + 1..=e));
    if rdis1 == 0 {
        return false;
    }
    let rdis = rdis1 + rdis0;
    let rpdis = rpdis1 + rpdis0;
    rpdis * KPDIS_RUN < rpdis + rdis
}

/// How many matches in the other file make a line worth investigating.
fn match_limit(nrec: usize, flags: u64) -> isize {
    if flags & NEED_MINIMAL != 0 {
        isize::MAX
    } else {
        (bogosqrt(nrec as u64) as isize).min(MAX_EQLIMIT)
    }
}

/// What to do with each of the `len` lines from `off` of `xdf`, given how
/// many lines of the other file each class has.
fn actions(
    cf: &Classifier,
    xdf: &File,
    off: isize,
    len: isize,
    other_count: fn(&Class) -> isize,
) -> Vec<Action> {
    let mlim = match_limit(xdf.nrec(), cf.flags);
    xdf.recs[off as usize..(off + len) as usize]
        .iter()
        .map(|rec| match other_count(&cf.classes[rec.class]) {
            0 => Action::Discard,
            nm if nm < mlim => Action::Keep,
            _ => Action::Investigate,
        })
        .collect()
}

/// `xdl_cleanup_records`: mark the lines with no match in the other file
/// as changed, and those with many matches among them too; list the rest
/// in `reference_index`.
fn cleanup_records<'a>(cf: &Classifier, xdf1: &mut File<'a>, xdf2: &mut File<'a>) {
    let off = xdf1.dstart;
    let len1 = xdf1.dend - off + 1;
    let len2 = xdf2.dend - off + 1;

    let action1 = actions(cf, xdf1, off, len1, |c| c.len2);
    let action2 = actions(cf, xdf2, off, len2, |c| c.len1);

    for (xdf, action, len) in [(xdf1, &action1, len1), (xdf2, &action2, len2)] {
        xdf.reference_index = Vec::with_capacity(len.max(0) as usize);
        for i in 0..len {
            let keep = match action[i as usize] {
                Action::Investigate => !clean_mmatch(action, i, len),
                a => a == Action::Keep,
            };
            if keep {
                xdf.reference_index.push((i + off) as usize);
            } else {
                xdf.set_changed(i + off, true);
            }
        }
    }
}

/// `xdl_trim_ends`: skip the lines both files start and end with.
fn trim_ends(xdf1: &mut File, xdf2: &mut File) {
    let same = |a: &Record, b: &Record| a.class == b.class;
    let lim = xdf1.nrec().min(xdf2.nrec());
    let start = xdf1
        .recs
        .iter()
        .zip(&xdf2.recs)
        .take(lim)
        .take_while(|(a, b)| same(a, b))
        .count();
    let end = xdf1
        .recs
        .iter()
        .rev()
        .zip(xdf2.recs.iter().rev())
        .take(lim - start)
        .take_while(|(a, b)| same(a, b))
        .count();
    xdf1.dstart = start as isize;
    xdf2.dstart = start as isize;
    xdf1.dend = (xdf1.nrec() - end) as isize - 1;
    xdf2.dend = (xdf2.nrec() - end) as isize - 1;
}

/// Split both files into lines, classify them, and, unless `flags` asks
/// for patience or histogram diff, trim the common ends and mark the lines
/// with no match as changed (`xdl_prepare_env`).
///
/// # Arguments
///
/// * `data1`: the old file.
/// * `data2`: the new file.
/// * `flags`: diff flags; the whitespace flags decide which lines are
///   equal.
pub fn prepare_env<'a>(data1: &'a [u8], data2: &'a [u8], flags: u64) -> Env<'a> {
    let alg = diff_alg(flags);
    let sample = if alg == HISTOGRAM_DIFF {
        GUESS_NLINES2
    } else {
        GUESS_NLINES1
    };
    let enl1 = guess_lines(data1, sample) + 1;
    let enl2 = guess_lines(data2, sample) + 1;

    let mut cf = Classifier::new(enl1 + enl2 + 1, flags);
    let mut file1 = prepare_ctx(1, data1, enl1, flags, &mut cf);
    let mut file2 = prepare_ctx(2, data2, enl2, flags, &mut cf);

    if alg != PATIENCE_DIFF && alg != HISTOGRAM_DIFF {
        trim_ends(&mut file1, &mut file2);
        cleanup_records(&cf, &mut file1, &mut file2);
    }
    Env { file1, file2 }
}
