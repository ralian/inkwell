//! Histogram diff, from `git/xdiff/xhistogram.c` (after JGit's
//! `HistogramDiff`).
//!
//! The range is split around the longest run of common lines whose lines
//! occur least often in the first file, and each side is diffed the same
//! way. Ranges whose common lines all occur too often go to Myers' diff.

use super::diffi::fall_back_diff;
use super::utils::hashbits;
use super::{DIFF_ALGORITHM_MASK, Env, Error, Params};

/// The longest chain of different lines in one hash bucket, and more than
/// the count of any line that can split a range.
const MAX_CHAIN_LENGTH: u32 = 64;

/// One line of the first range, and how often it occurs there
/// (`struct record`).
struct Rec {
    /// Its last occurrence not yet scanned past, counting from 1; earlier
    /// ones follow through `Index::next_ptrs`.
    ptr: usize,
    cnt: u32,
    /// The next record in the same bucket.
    next: Option<usize>,
}

/// The lines of the first range, by bucket (`struct histindex`).
struct Index<'e, 'a> {
    env: &'e Env<'a>,
    table_bits: u32,
    /// The first record of each bucket (`records`).
    buckets: Vec<Option<usize>>,
    recs: Vec<Rec>,
    /// The record of each line, from `ptr_shift` (`line_map`).
    line_map: Vec<usize>,
    /// The next occurrence of each line's class, or 0 (`next_ptrs`).
    next_ptrs: Vec<usize>,
    ptr_shift: usize,
    /// The lowest count of a common run found so far (`cnt`).
    cnt: u32,
    has_common: bool,
}

/// Where the best common run is: lines `begin1..=end1` of the first file
/// and `begin2..=end2` of the second, or all 0 (`struct region`).
#[derive(Default)]
struct Region {
    begin1: usize,
    end1: usize,
    begin2: usize,
    end2: usize,
}

impl<'e, 'a> Index<'e, 'a> {
    fn class1(&self, line: usize) -> usize {
        self.env.file1.recs[line - 1].class
    }

    fn class2(&self, line: usize) -> usize {
        self.env.file2.recs[line - 1].class
    }

    /// `TABLE_HASH`, which is `XDL_HASHLONG` of the class.
    fn bucket(&self, class: usize) -> usize {
        let bits = self.table_bits;
        (class + (class >> bits)) & ((1 << bits) - 1)
    }

    /// `CNT`: how often the class of `line` occurs in the first range.
    fn count(&self, line: usize) -> u32 {
        self.recs[self.line_map[line - self.ptr_shift]].cnt
    }

    /// `scanA`: index the lines of the first range, last to first. Fails
    /// when a bucket would chain more than [`MAX_CHAIN_LENGTH`] different
    /// lines.
    fn scan_a(&mut self, line1: usize, count1: usize) -> Result<(), Error> {
        for ptr in (line1..line1 + count1).rev() {
            let class = self.class1(ptr);
            let bucket = self.bucket(class);
            let mut at = self.buckets[bucket];
            let mut chain_len = 0;
            let mut found = None;
            while let Some(r) = at {
                if self.class1(self.recs[r].ptr) == class {
                    found = Some(r);
                    break;
                }
                at = self.recs[r].next;
                chain_len += 1;
            }
            let r = match found {
                Some(r) => {
                    let rec = &mut self.recs[r];
                    self.next_ptrs[ptr - self.ptr_shift] = rec.ptr;
                    rec.ptr = ptr;
                    rec.cnt = rec.cnt.saturating_add(1);
                    r
                }
                None if chain_len == MAX_CHAIN_LENGTH => return Err(Error::HistogramChain),
                None => {
                    self.recs.push(Rec {
                        ptr,
                        cnt: 1,
                        next: self.buckets[bucket],
                    });
                    self.buckets[bucket] = Some(self.recs.len() - 1);
                    self.recs.len() - 1
                }
            };
            self.line_map[ptr - self.ptr_shift] = r;
        }
        Ok(())
    }

    /// `try_lcs`: find the common runs through line `b_ptr` of the second
    /// range and keep the best in `lcs`. Returns the next line to try.
    fn try_lcs(
        &mut self,
        lcs: &mut Region,
        b_ptr: usize,
        (line1, count1): (usize, usize),
        (line2, count2): (usize, usize),
    ) -> usize {
        let (end1, end2) = (line1 + count1 - 1, line2 + count2 - 1);
        let mut b_next = b_ptr + 1;
        let class_b = self.class2(b_ptr);
        let mut at = self.buckets[self.bucket(class_b)];

        while let Some(r) = at {
            at = self.recs[r].next;
            let (rec_ptr, rec_cnt) = (self.recs[r].ptr, self.recs[r].cnt);
            if rec_cnt > self.cnt {
                if !self.has_common {
                    self.has_common = self.class1(rec_ptr) == class_b;
                }
                continue;
            }
            let mut as_ = rec_ptr;
            if self.class1(as_) != class_b {
                continue;
            }

            self.has_common = true;
            loop {
                let mut np = self.next_ptrs[as_ - self.ptr_shift];
                let mut bs = b_ptr;
                let mut ae = as_;
                let mut be = bs;
                let mut rc = rec_cnt;

                while line1 < as_ && line2 < bs && self.class1(as_ - 1) == self.class2(bs - 1) {
                    as_ -= 1;
                    bs -= 1;
                    if 1 < rc {
                        rc = rc.min(self.count(as_));
                    }
                }
                while ae < end1 && be < end2 && self.class1(ae + 1) == self.class2(be + 1) {
                    ae += 1;
                    be += 1;
                    if 1 < rc {
                        rc = rc.min(self.count(ae));
                    }
                }

                if b_next <= be {
                    b_next = be + 1;
                }
                if lcs.end1 - lcs.begin1 < ae - as_ || rc < self.cnt {
                    *lcs = Region {
                        begin1: as_,
                        end1: ae,
                        begin2: bs,
                        end2: be,
                    };
                    self.cnt = rc;
                }

                // Skip the occurrences inside the run just found.
                while np != 0 && np <= ae {
                    np = self.next_ptrs[np - self.ptr_shift];
                }
                if np == 0 {
                    break;
                }
                as_ = np;
            }
        }
        b_next
    }
}

/// How [`find_lcs`] went.
enum Lcs {
    /// The best common run, or all 0 if the ranges share no line.
    Found(Region),
    /// The ranges share lines, but all occur too often: use Myers' diff.
    FallBack,
}

/// `find_lcs`: the best common run of the two ranges.
fn find_lcs(env: &Env, range1: (usize, usize), range2: (usize, usize)) -> Result<Lcs, Error> {
    let (line1, count1) = range1;
    let table_bits = hashbits(count1 as u32);
    let mut index = Index {
        env,
        table_bits,
        buckets: vec![None; 1 << table_bits],
        recs: Vec::with_capacity(count1 / 4 + 1),
        line_map: vec![0; count1],
        next_ptrs: vec![0; count1],
        ptr_shift: line1,
        cnt: 0,
        has_common: false,
    };
    index.scan_a(line1, count1)?;
    index.cnt = MAX_CHAIN_LENGTH + 1;

    let mut lcs = Region::default();
    let (line2, count2) = range2;
    let mut b_ptr = line2;
    while b_ptr < line2 + count2 {
        b_ptr = index.try_lcs(&mut lcs, b_ptr, range1, range2);
    }

    Ok(if index.has_common && MAX_CHAIN_LENGTH < index.cnt {
        Lcs::FallBack
    } else {
        Lcs::Found(lcs)
    })
}

/// `histogram_diff`: diff `count1` lines from `line1` of the first file
/// against `count2` lines from `line2` of the second, counting from 1.
fn histogram_diff(
    env: &mut Env,
    params: &Params,
    (mut line1, mut count1): (usize, usize),
    (mut line2, mut count2): (usize, usize),
) -> Result<(), Error> {
    let mark_all =
        |env: &mut Env, (line1, count1): (usize, usize), (line2, count2): (usize, usize)| {
            env.file1.changed_lines_mut()[line1 - 1..][..count1].fill(true);
            env.file2.changed_lines_mut()[line2 - 1..][..count2].fill(true);
        };
    loop {
        if count1 == 0 && count2 == 0 {
            return Ok(());
        }
        if line1 + count1 - 1 >= u32::MAX as usize {
            return Err(Error::TooManyLines);
        }
        if count1 == 0 || count2 == 0 {
            mark_all(env, (line1, count1), (line2, count2));
            return Ok(());
        }

        match find_lcs(env, (line1, count1), (line2, count2))? {
            Lcs::FallBack => {
                let classic = Params {
                    flags: params.flags & !DIFF_ALGORITHM_MASK,
                    ..Params::default()
                };
                let Env { file1, file2 } = env;
                fall_back_diff(file1, file2, &classic, (line1, count1), (line2, count2));
                return Ok(());
            }
            Lcs::Found(lcs) if lcs.begin1 == 0 && lcs.begin2 == 0 => {
                mark_all(env, (line1, count1), (line2, count2));
                return Ok(());
            }
            Lcs::Found(lcs) => {
                histogram_diff(
                    env,
                    params,
                    (line1, lcs.begin1 - line1),
                    (line2, lcs.begin2 - line2),
                )?;
                count1 = line1 + count1 - 1 - lcs.end1;
                line1 = lcs.end1 + 1;
                count2 = line2 + count2 - 1 - lcs.end2;
                line2 = lcs.end2 + 1;
            }
        }
    }
}

/// Mark the changed lines of prepared files with histogram diff
/// (`xdl_do_histogram_diff`).
///
/// # Arguments
///
/// * `params`: how to diff.
/// * `env`: the files, from [`prepare_env`](super::prepare::prepare_env)
///   with [`HISTOGRAM_DIFF`](super::HISTOGRAM_DIFF).
///
/// # Errors
///
/// [`Error::HistogramChain`] if a range of the first file has more than 64
/// different lines in one bucket of the hash table, where git's `scanA`
/// gives up; [`Error::TooManyLines`] if a file has `u32::MAX` lines or more.
pub fn do_histogram_diff(params: &Params, env: &mut Env) -> Result<(), Error> {
    let range = |xdf: &super::File| {
        (
            (xdf.dstart + 1) as usize,
            (xdf.dend - xdf.dstart + 1) as usize,
        )
    };
    let (range1, range2) = (range(&env.file1), range(&env.file2));
    histogram_diff(env, params, range1, range2)
}
