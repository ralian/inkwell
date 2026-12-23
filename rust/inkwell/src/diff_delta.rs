//! Delta compression from `git/diff-delta.c` and `git/delta.h`.
//!
//! A delta rebuilds a target buffer from a source buffer with copy and
//! insert opcodes, in the format `patch_delta` reads. The output is byte for
//! byte the delta git creates; `plan/diff-delta.md` lists what replaces the C
//! machinery.
//!
//! # Warning
//!
//! Two behaviours are copied from git on purpose, so that deltas match:
//!
//! - **`max_size` can reject a delta that fits.** See
//!   [`DeltaIndex::create_delta`].
//! - **Large buffers hit 32-bit limits.** Only the first 4 GiB of a source
//!   is indexed, so nothing after that can be copied. See [`DeltaIndex::new`].

use crate::varint::push_size;
use std::mem::size_of;
use std::ops::ControlFlow::{Break, Continue};

const HASH_LIMIT: usize = 64;
const RABIN_SHIFT: u32 = 23;
const RABIN_WINDOW: usize = 16;
const RABIN_POLY: u64 = 0xab59_b4d1;
const MAX_INSERT: usize = 0x7f;
const MIN_COPY: usize = 4;
const MAX_COPY: usize = 0x10000;
const GOOD_ENOUGH: usize = 4096;
const MAX_OFFSET: usize = 0xffff_ffff;

const fn reduce(mut v: u64) -> u32 {
    let mut bit = 63;
    while bit >= 31 {
        if v >> bit & 1 != 0 {
            v ^= RABIN_POLY << (bit - 31);
        }
        bit -= 1;
    }
    v as u32
}

const T: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = reduce((i as u64) << 31) | ((i as u32 & 1) << 31);
        i += 1;
    }
    t
};

const U: [u32; 256] = {
    let mut u = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u32;
        let mut k = 1;
        while k < RABIN_WINDOW {
            v = reduce((v as u64) << 8);
            k += 1;
        }
        u[i] = v;
        i += 1;
    }
    u
};

fn rabin_step(val: u32, byte: u8) -> u32 {
    ((val << 8) | u32::from(byte)) ^ T[(val >> RABIN_SHIFT) as usize]
}

fn rabin(window: &[u8]) -> u32 {
    window.iter().fold(0, |val, &b| rabin_step(val, b))
}

#[derive(Clone, Copy)]
struct Entry {
    pos: usize,
    val: u32,
}

/// An index of a source buffer for creating deltas against it
/// (`struct delta_index`).
///
/// It borrows the source, which therefore outlives the index; dropping the
/// index is `free_delta_index`.
pub struct DeltaIndex<'a> {
    src: &'a [u8],
    hash_mask: u32,
    bucket_starts: Vec<usize>,
    entries: Vec<Entry>,
}

impl<'a> DeltaIndex<'a> {
    /// Index `src` (`create_delta_index`).
    ///
    /// - `src`: the source buffer that deltas created from this index copy
    ///   from.
    ///
    /// Returns `None` if `src` is empty.
    ///
    /// # Warning
    ///
    /// **Only the first 4 GiB of `src` is indexed**, because delta copy
    /// offsets are 32 bits. Bytes after that are never copied; a target that
    /// repeats them gets them as inserts. A single copy also covers at most
    /// 64 KiB, so longer matches become several copies. git behaves the same.
    pub fn new(src: &'a [u8]) -> Option<Self> {
        let blocks = src.len().checked_sub(1)?.min(MAX_OFFSET - 1) / RABIN_WINDOW;
        let hsize = (blocks / 4).next_power_of_two().max(16);
        let hash_mask = (hsize - 1) as u32;
        let bucket = |e: &Entry| (e.val & hash_mask) as usize;

        let mut entries: Vec<Entry> = (1..=blocks)
            .rev()
            .map(|k| {
                let pos = k * RABIN_WINDOW;
                Entry {
                    pos,
                    val: rabin(&src[pos + 1 - RABIN_WINDOW..=pos]),
                }
            })
            .collect();
        entries.dedup_by(|lower, kept| {
            let same = lower.val == kept.val;
            if same {
                kept.pos = lower.pos;
            }
            same
        });
        entries.reverse();
        entries.sort_by_key(bucket);
        let entries: Vec<Entry> = entries
            .chunk_by(|a, b| bucket(a) == bucket(b))
            .flat_map(cull)
            .collect();
        let bucket_starts = (0..=hsize)
            .map(|b| entries.partition_point(|e| bucket(e) < b))
            .collect();

        Some(DeltaIndex {
            src,
            hash_mask,
            bucket_starts,
            entries,
        })
    }

    /// Bytes of memory the index uses (`sizeof_delta_index`). This is the
    /// size of the Rust allocations, not of git's C index.
    pub fn mem_size(&self) -> usize {
        size_of::<Self>()
            + self.bucket_starts.capacity() * size_of::<usize>()
            + self.entries.capacity() * size_of::<Entry>()
    }

    /// Create a delta that rebuilds `trg` from the indexed source
    /// (`create_delta`).
    ///
    /// - `trg`: the target buffer.
    /// - `max_size`: if given, the largest delta wanted.
    ///
    /// Returns `None` if `trg` is empty or the delta grows larger than
    /// `max_size` while it is built.
    ///
    /// # Warning
    ///
    /// **`max_size` can reject a delta that fits.** The limit is checked
    /// after every opcode. When an insert runs into a copy, the insert is
    /// shortened afterwards, so the delta can pass `max_size` and then shrink
    /// back under it; it is still rejected. A `max_size` equal to the
    /// finished delta's length can therefore return `None`. git behaves the
    /// same, and this is kept so the output matches git.
    pub fn create_delta(&self, trg: &[u8], max_size: Option<usize>) -> Option<Vec<u8>> {
        if trg.is_empty() {
            return None;
        }
        let too_big = |out: &Vec<u8>| max_size.is_some_and(|max| out.len() > max);

        let mut out = Vec::new();
        push_size(&mut out, self.src.len() as u64);
        push_size(&mut out, trg.len() as u64);

        let head = &trg[..trg.len().min(RABIN_WINDOW)];
        out.push(0);
        out.extend_from_slice(head);
        let mut val = rabin(head);
        let mut inscnt = head.len();
        let mut pos = head.len();
        let (mut moff, mut msize) = (0, 0);

        while pos < trg.len() {
            if msize < GOOD_ENOUGH {
                val ^= U[usize::from(trg[pos - RABIN_WINDOW])];
                val = rabin_step(val, trg[pos]);
                (moff, msize) = self.longest_match(val, &trg[pos..], (moff, msize));
            }

            if msize < MIN_COPY {
                if inscnt == 0 {
                    out.push(0);
                }
                out.push(trg[pos]);
                pos += 1;
                inscnt += 1;
                if inscnt == MAX_INSERT {
                    close_insert(&mut out, inscnt);
                    inscnt = 0;
                }
                msize = 0;
            } else {
                if inscnt > 0 {
                    let back = (1..=inscnt.min(moff))
                        .take_while(|&k| self.src[moff - k] == trg[pos - k])
                        .count();
                    moff -= back;
                    pos -= back;
                    msize += back;
                    inscnt -= back;
                    out.truncate(out.len() - back);
                    if inscnt == 0 {
                        out.pop();
                    } else {
                        close_insert(&mut out, inscnt);
                    }
                    inscnt = 0;
                }

                let left = msize.saturating_sub(MAX_COPY);
                msize -= left;
                push_copy(&mut out, moff, msize);
                pos += msize;
                moff += msize;
                msize = if moff > MAX_OFFSET { 0 } else { left };
                if msize < GOOD_ENOUGH {
                    val = rabin(&trg[pos - RABIN_WINDOW..pos]);
                }
            }

            if too_big(&out) {
                return None;
            }
        }

        if inscnt > 0 {
            close_insert(&mut out, inscnt);
        }
        (!too_big(&out)).then_some(out)
    }

    fn longest_match(&self, val: u32, trg: &[u8], best: (usize, usize)) -> (usize, usize) {
        let b = (val & self.hash_mask) as usize;
        let bucket = &self.entries[self.bucket_starts[b]..self.bucket_starts[b + 1]];
        let (Break(best) | Continue(best)) =
            bucket
                .iter()
                .filter(|e| e.val == val)
                .try_fold(best, |(moff, msize), e| {
                    let limit = (self.src.len() - e.pos).min(trg.len());
                    if limit <= msize {
                        return Break((moff, msize));
                    }
                    let len = self.src[e.pos..e.pos + limit]
                        .iter()
                        .zip(trg)
                        .take_while(|(a, b)| a == b)
                        .count();
                    let best = if len > msize {
                        (e.pos, len)
                    } else {
                        (moff, msize)
                    };
                    if best.1 >= GOOD_ENOUGH {
                        Break(best)
                    } else {
                        Continue(best)
                    }
                });
        best
    }
}

/// Create a delta that rebuilds `trg` from `src` (`diff_delta`).
///
/// - `src`: the source buffer.
/// - `trg`: the target buffer.
/// - `max_size`: if given, the largest delta wanted.
///
/// Returns `None` if either buffer is empty or the delta grows larger than
/// `max_size` while it is built.
///
/// # Warning
///
/// **`max_size` can reject a delta that fits**, and **only the first 4 GiB
/// of `src` is indexed.** Both match git; see [`DeltaIndex::create_delta`]
/// and [`DeltaIndex::new`].
pub fn diff_delta(src: &[u8], trg: &[u8], max_size: Option<usize>) -> Option<Vec<u8>> {
    DeltaIndex::new(src)?.create_delta(trg, max_size)
}

fn cull(bucket: &[Entry]) -> impl Iterator<Item = Entry> + '_ {
    let excess = bucket.len().saturating_sub(HASH_LIMIT) as isize;
    let limit = HASH_LIMIT as isize;
    let (mut acc, mut skip) = (0, 0);
    bucket.iter().copied().filter(move |_| {
        if skip > 0 {
            skip -= 1;
            return false;
        }
        acc += excess;
        skip = (acc + limit - 1) / limit;
        acc -= skip * limit;
        true
    })
}

fn close_insert(out: &mut [u8], inscnt: usize) {
    let slot = out.len() - inscnt - 1;
    out[slot] = inscnt as u8;
}

fn push_copy(out: &mut Vec<u8>, moff: usize, msize: usize) {
    let fields = (moff as u32)
        .to_le_bytes()
        .into_iter()
        .chain((msize as u16).to_le_bytes())
        .enumerate()
        .filter(|&(_, b)| b != 0);
    out.push(fields.clone().fold(0x80, |cmd, (i, _)| cmd | 1 << i));
    out.extend(fields.map(|(_, b)| b));
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use layout_check::Probe;

    use super::{T, U};

    #[test]
    fn rabin_tables_match_c() {
        let git = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git");
        let mut probe = Probe::new("rabin_tables_probe");
        probe
            .include_dir(&git)
            .header("git-compat-util.h")
            .header("diff-delta.c")
            .prelude("NORETURN void die(const char *err UNUSED, ...) { abort(); }");
        for (name, table) in [("T", &T), ("U", &U)] {
            for (i, &v) in table.iter().enumerate() {
                probe.constant(&format!("{name}[{i}]"), v);
            }
        }
        probe.run();
    }
}
