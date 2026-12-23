//! Patience diff, from `git/xdiff/xpatience.c`.
//!
//! Lines that occur once in each file are matched in the longest sequence
//! that keeps their order, the common lines are grown around them, and the
//! ranges between are diffed the same way; ranges with no such lines go to
//! Myers' diff.

use std::collections::HashMap;
use std::collections::hash_map::Entry as Slot;

use super::diffi::fall_back_diff;
use super::{DIFF_ALGORITHM_MASK, Env, Params};

/// How often a line occurs in the second file's range.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line2 {
    /// Not at all (git's 0).
    None,
    /// Once, at this line, counting from 1.
    At(usize),
    /// More than once, or the line is not unique in the first file
    /// (`NON_UNIQUE`).
    NonUnique,
}

/// A line of the first file's range (`struct entry`), for each class.
struct Entry {
    line1: usize,
    line2: Line2,
    /// The previous entry of the longest sequence ending here, by index.
    previous: Option<usize>,
}

/// The unique lines of two ranges (`struct hashmap`): entries in the order
/// their class first occurs in the first file.
struct Unique {
    entries: Vec<Entry>,
    /// Some line of the second range is in the first (`has_matches`).
    has_matches: bool,
}

/// `fill_hashmap` and `insert_record`.
fn fill(env: &Env, line1: usize, count1: usize, line2: usize, count2: usize) -> Unique {
    let mut entries: Vec<Entry> = Vec::with_capacity(count1);
    let mut by_class: HashMap<usize, usize> = HashMap::with_capacity(count1);
    for line in line1..line1 + count1 {
        match by_class.entry(env.file1.recs[line - 1].class) {
            Slot::Occupied(e) => entries[*e.get()].line2 = Line2::NonUnique,
            Slot::Vacant(e) => {
                e.insert(entries.len());
                entries.push(Entry {
                    line1: line,
                    line2: Line2::None,
                    previous: None,
                });
            }
        }
    }
    let mut has_matches = false;
    for line in line2..line2 + count2 {
        if let Some(&i) = by_class.get(&env.file2.recs[line - 1].class) {
            has_matches = true;
            let entry = &mut entries[i];
            entry.line2 = match entry.line2 {
                Line2::None => Line2::At(line),
                _ => Line2::NonUnique,
            };
        }
    }
    Unique {
        entries,
        has_matches,
    }
}

/// Whether the line of the second file at `line2` starts with an anchor
/// (`is_anchor`). Like git's `strncmp`, the match can run past the line.
fn is_anchor(env: &Env, params: &Params, line2: usize) -> bool {
    let rest = &env.file2.data[env.file2.recs[line2 - 1].offset..];
    params.anchors.iter().any(|a| rest.starts_with(a))
}

/// `find_longest_common_sequence`: the longest sequence of unique common
/// lines in the order of both files, as `(line1, line2)` pairs, with every
/// anchor that can be kept.
fn longest_common_sequence(map: &mut Unique, env: &Env, params: &Params) -> Vec<(usize, usize)> {
    let line2 = |e: &Entry| match e.line2 {
        Line2::At(l) => l,
        _ => unreachable!(),
    };
    // sequence[i] ends the best sequence of length i + 1 found so far.
    let mut sequence: Vec<usize> = Vec::with_capacity(map.entries.len());
    let mut longest = 0;
    // Entries of sequence up to this one must not be replaced.
    let mut anchor_i: Option<usize> = None;

    for idx in 0..map.entries.len() {
        let Line2::At(l2) = map.entries[idx].line2 else {
            continue;
        };
        // The length of the longest sequence this entry can extend.
        let i = if longest == 0 || l2 > line2(&map.entries[sequence[longest - 1]]) {
            longest
        } else {
            sequence[..longest].partition_point(|&s| line2(&map.entries[s]) <= l2)
        };
        map.entries[idx].previous = i.checked_sub(1).map(|p| sequence[p]);
        if anchor_i.is_some_and(|a| i <= a) {
            continue;
        }
        if i == sequence.len() {
            sequence.push(idx);
        } else {
            sequence[i] = idx;
        }
        if is_anchor(env, params, l2) {
            anchor_i = Some(i);
            longest = i + 1;
        } else if i == longest {
            longest += 1;
        }
    }

    if longest == 0 {
        return Vec::new();
    }
    let mut chain = Vec::new();
    let mut at = Some(sequence[longest - 1]);
    while let Some(idx) = at {
        let e = &map.entries[idx];
        chain.push((e.line1, line2(e)));
        at = e.previous;
    }
    chain.reverse();
    chain
}

/// Whether line `line1` of the first file equals line `line2` of the
/// second, counting from 1 (`match`).
fn matches(env: &Env, line1: usize, line2: usize) -> bool {
    env.file1.recs[line1 - 1].class == env.file2.recs[line2 - 1].class
}

/// `walk_common_sequence`: grow the common lines around each pair of
/// `chain` and diff the ranges between them.
fn walk_common_sequence(
    env: &mut Env,
    params: &Params,
    chain: &[(usize, usize)],
    (mut line1, count1): (usize, usize),
    (mut line2, count2): (usize, usize),
) {
    let (end1, end2) = (line1 + count1, line2 + count2);
    let mut k = 0;
    loop {
        let (mut next1, mut next2) = match chain.get(k) {
            Some(&(n1, n2)) => (n1, n2),
            None => (end1, end2),
        };
        if k < chain.len() {
            while next1 > line1 && next2 > line2 && matches(env, next1 - 1, next2 - 1) {
                next1 -= 1;
                next2 -= 1;
            }
        }
        while line1 < next1 && line2 < next2 && matches(env, line1, line2) {
            line1 += 1;
            line2 += 1;
        }

        if next1 > line1 || next2 > line2 {
            patience_diff(env, params, (line1, next1 - line1), (line2, next2 - line2));
        }
        if k == chain.len() {
            return;
        }

        while chain
            .get(k + 1)
            .is_some_and(|&(n1, n2)| n1 == chain[k].0 + 1 && n2 == chain[k].1 + 1)
        {
            k += 1;
        }
        line1 = chain[k].0 + 1;
        line2 = chain[k].1 + 1;
        k += 1;
    }
}

/// `patience_diff`: diff `count1` lines from `line1` of the first file
/// against `count2` lines from `line2` of the second, counting from 1.
fn patience_diff(
    env: &mut Env,
    params: &Params,
    (line1, count1): (usize, usize),
    (line2, count2): (usize, usize),
) {
    let mark_all = |env: &mut Env, first: bool, line: usize, count: usize| {
        let xdf = if first {
            &mut env.file1
        } else {
            &mut env.file2
        };
        xdf.changed_lines_mut()[line - 1..][..count].fill(true);
    };
    if count1 == 0 {
        mark_all(env, false, line2, count2);
        return;
    } else if count2 == 0 {
        mark_all(env, true, line1, count1);
        return;
    }

    let mut map = fill(env, line1, count1, line2, count2);
    if !map.has_matches {
        mark_all(env, true, line1, count1);
        mark_all(env, false, line2, count2);
        return;
    }

    let chain = longest_common_sequence(&mut map, env, params);
    if chain.is_empty() {
        let classic = Params {
            flags: params.flags & !DIFF_ALGORITHM_MASK,
            ..Params::default()
        };
        let Env { file1, file2 } = env;
        fall_back_diff(file1, file2, &classic, (line1, count1), (line2, count2));
    } else {
        walk_common_sequence(env, params, &chain, (line1, count1), (line2, count2));
    }
}

/// Mark the changed lines of prepared files with patience diff
/// (`xdl_do_patience_diff`).
///
/// # Arguments
///
/// * `params`: how to diff; `anchors` are lines to keep unchanged if
///   possible.
/// * `env`: the files, from [`prepare_env`](super::prepare::prepare_env)
///   with [`PATIENCE_DIFF`](super::PATIENCE_DIFF).
pub fn do_patience_diff(params: &Params, env: &mut Env) {
    let (n1, n2) = (env.file1.nrec(), env.file2.nrec());
    patience_diff(env, params, (1, n1), (1, n2));
}
