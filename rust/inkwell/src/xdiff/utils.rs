//! Line hashing, line comparison and hunk headers, from
//! `git/xdiff/xutils.c` and `git/xdiff/xutils.h`.
//!
//! Whitespace is git's `isspace`: space, tab, newline and carriage return
//! ([`crate::ctype::is_space`]), not vertical tab or form feed.

use crate::ctype::is_space;

use super::{
    IGNORE_CR_AT_EOL, IGNORE_WHITESPACE, IGNORE_WHITESPACE_AT_EOL, IGNORE_WHITESPACE_CHANGE,
    WHITESPACE_FLAGS,
};

/// The text git adds after a line that does not end in a newline.
pub const NO_NEWLINE: &[u8] = b"\n\\ No newline at end of file\n";

/// Where diff output goes (`xdemitcb_t`).
///
/// Every method can fail with [`Error`](Self::Error), which stops the diff
/// and is returned to its caller, as a callback returning -1 does in git.
pub trait Emit {
    /// What a callback that stops the output returns.
    type Error;

    /// Write one line of output, given in parts (`out_line`): for a diff
    /// line, the prefix, the line itself and, if it has no newline,
    /// [`NO_NEWLINE`].
    ///
    /// # Arguments
    ///
    /// * `parts`: the pieces of the line, in order.
    fn line(&mut self, parts: &[&[u8]]) -> Result<(), Self::Error>;

    /// Start a hunk (`out_hunk`). A start is the line before the hunk when
    /// its count is 0, as in a unified diff header.
    ///
    /// By default this formats the header, `@@ -1,2 +1,3 @@ func`, and
    /// writes it with [`line`](Self::line), as git does when `out_hunk` is
    /// `NULL`.
    ///
    /// # Arguments
    ///
    /// * `old_begin`, `old_nr`: the first line and line count in the old
    ///   file.
    /// * `new_begin`, `new_nr`: the same in the new file.
    /// * `func`: the function name for the header, possibly empty.
    fn hunk(
        &mut self,
        old_begin: i64,
        old_nr: i64,
        new_begin: i64,
        new_nr: i64,
        func: &[u8],
    ) -> Result<(), Self::Error> {
        let header = format_hunk_hdr(old_begin, old_nr, new_begin, new_nr, func);
        self.line(&[&header])
    }
}

/// An approximate square root, a power of two between `sqrt(n)` and
/// `2 * sqrt(n)` (`xdl_bogosqrt`).
///
/// # Arguments
///
/// * `n`: the number.
pub fn bogosqrt(mut n: u64) -> u64 {
    let mut i = 1;
    while n > 0 {
        i <<= 1;
        n >>= 2;
    }
    i
}

/// Write one line of a diff: `prefix`, `rec`, and [`NO_NEWLINE`] if `rec`
/// does not end in a newline (`xdl_emit_diffrec`).
///
/// # Arguments
///
/// * `rec`: the line.
/// * `prefix`: what goes before it, such as `+`.
/// * `ecb`: where to write it.
pub fn emit_diffrec<E: Emit + ?Sized>(
    rec: &[u8],
    prefix: &[u8],
    ecb: &mut E,
) -> Result<(), E::Error> {
    if rec.last().is_some_and(|&c| c != b'\n') {
        ecb.line(&[prefix, rec, NO_NEWLINE])
    } else {
        ecb.line(&[prefix, rec])
    }
}

/// Estimate the number of lines in `data` from the average length of its
/// first `sample` lines, plus one (`xdl_guess_lines`).
///
/// # Arguments
///
/// * `data`: the file's contents.
/// * `sample`: how many lines to measure.
pub fn guess_lines(data: &[u8], sample: usize) -> usize {
    let lines = data.split_inclusive(|&c| c == b'\n').take(sample);
    let (nl, tsize) = lines.fold((0, 0), |(nl, size), line| (nl + 1, size + line.len()));
    let nl = if nl > 0 && tsize > 0 {
        data.len() / (tsize / nl)
    } else {
        nl
    };
    nl + 1
}

/// Whether `line` is blank (`xdl_blankline`): with no whitespace flag, at
/// most one byte (its newline); otherwise only whitespace.
///
/// # Arguments
///
/// * `line`: the line, with its newline if it has one.
/// * `flags`: diff flags.
pub fn blankline(line: &[u8], flags: u64) -> bool {
    if flags & WHITESPACE_FLAGS == 0 {
        line.len() <= 1
    } else {
        line.iter().all(|&c| is_space(c))
    }
}

/// Whether nothing but an optional CR before the newline is left of `l`
/// after `i` bytes.
fn ends_with_optional_cr(l: &[u8], i: usize) -> bool {
    let complete = l.last() == Some(&b'\n');
    let s = l.len() - usize::from(complete);
    s == i || (complete && s == i + 1 && l[i] == b'\r')
}

/// Whether two lines are equal under the whitespace flags in `flags`
/// (`xdl_recmatch`).
///
/// `IGNORE_WHITESPACE` matches whatever `IGNORE_WHITESPACE_CHANGE` matches,
/// which matches whatever `IGNORE_WHITESPACE_AT_EOL` matches, which matches
/// whatever `IGNORE_CR_AT_EOL` matches; the strongest flag set is used.
///
/// # Arguments
///
/// * `l1`, `l2`: the lines, with their newlines.
/// * `flags`: diff flags.
pub fn recmatch(l1: &[u8], l2: &[u8], flags: u64) -> bool {
    if l1 == l2 {
        return true;
    }
    if flags & WHITESPACE_FLAGS == 0 {
        return false;
    }
    let (s1, s2) = (l1.len(), l2.len());
    let skip = |l: &[u8], i: usize| i + span_space(&l[i..]);
    let (mut i1, mut i2) = (0, 0);

    if flags & IGNORE_WHITESPACE != 0 {
        loop {
            i1 = skip(l1, i1);
            i2 = skip(l2, i2);
            if i1 >= s1 || i2 >= s2 {
                break;
            }
            if l1[i1] != l2[i2] {
                return false;
            }
            i1 += 1;
            i2 += 1;
        }
    } else if flags & IGNORE_WHITESPACE_CHANGE != 0 {
        while i1 < s1 && i2 < s2 {
            if is_space(l1[i1]) && is_space(l2[i2]) {
                i1 = skip(l1, i1);
                i2 = skip(l2, i2);
                continue;
            }
            if l1[i1] != l2[i2] {
                return false;
            }
            i1 += 1;
            i2 += 1;
        }
    } else {
        let common = l1.iter().zip(l2).take_while(|(a, b)| a == b).count();
        (i1, i2) = (common, common);
        if flags & IGNORE_WHITESPACE_AT_EOL == 0 && flags & IGNORE_CR_AT_EOL != 0 {
            return ends_with_optional_cr(l1, i1) && ends_with_optional_cr(l2, i2);
        }
    }

    skip(l1, i1) == s1 && skip(l2, i2) == s2
}

fn span_space(s: &[u8]) -> usize {
    s.iter().take_while(|&&c| is_space(c)).count()
}

/// One step of git's line hash: `ha * 33 ^ c`.
fn hash_step(ha: u64, c: u8) -> u64 {
    ha.wrapping_add(ha << 5) ^ u64::from(c)
}

/// The hash of the line at the start of `data`, ignoring whitespace as
/// `flags` asks, and the length of the line with its newline
/// (`xdl_hash_record_with_whitespace`).
///
/// Lines that [`recmatch`] says are equal have the same hash.
///
/// # Arguments
///
/// * `data`: the rest of the file, starting at the line.
/// * `flags`: diff flags.
pub fn hash_record_with_whitespace(data: &[u8], flags: u64) -> (u64, usize) {
    let top = data.len();
    let cr_at_eol_only = flags & WHITESPACE_FLAGS == IGNORE_CR_AT_EOL;
    let mut ha: u64 = 5381;
    let mut ptr = 0;
    while ptr < top && data[ptr] != b'\n' {
        let c = data[ptr];
        if cr_at_eol_only {
            if c == b'\r' && data.get(ptr + 1) == Some(&b'\n') {
                ptr += 1;
                continue;
            }
        } else if is_space(c) {
            let start = ptr;
            while ptr + 1 < top && is_space(data[ptr + 1]) && data[ptr + 1] != b'\n' {
                ptr += 1;
            }
            let at_eol = top <= ptr + 1 || data[ptr + 1] == b'\n';
            if flags & IGNORE_WHITESPACE != 0 {
            } else if flags & IGNORE_WHITESPACE_CHANGE != 0 && !at_eol {
                ha = hash_step(ha, b' ');
            } else if flags & IGNORE_WHITESPACE_AT_EOL != 0 && !at_eol {
                ha = data[start..=ptr].iter().fold(ha, |ha, &c| hash_step(ha, c));
            }
            ptr += 1;
            continue;
        }
        ha = hash_step(ha, c);
        ptr += 1;
    }
    (ha, if ptr < top { ptr + 1 } else { ptr })
}

/// The hash of the line at the start of `data`, and the length of the line
/// with its newline (`xdl_hash_record_verbatim`).
///
/// This is djb2, `ha * 33 + c`; git computes it two bytes at a time, with
/// the same result.
///
/// # Arguments
///
/// * `data`: the rest of the file, starting at the line.
pub fn hash_record_verbatim(data: &[u8]) -> (u64, usize) {
    let (line, len) = match data.iter().position(|&c| c == b'\n') {
        Some(i) => (&data[..i], i + 1),
        None => (data, data.len()),
    };
    let ha = line.iter().fold(5381u64, |ha, &c| {
        ha.wrapping_mul(33).wrapping_add(u64::from(c))
    });
    (ha, len)
}

/// The hash of the line at the start of `data` and its length with its
/// newline (`xdl_hash_record`): [`hash_record_with_whitespace`] if `flags`
/// has a whitespace flag, otherwise [`hash_record_verbatim`].
///
/// # Arguments
///
/// * `data`: the rest of the file, starting at the line.
/// * `flags`: diff flags.
pub fn hash_record(data: &[u8], flags: u64) -> (u64, usize) {
    if flags & WHITESPACE_FLAGS != 0 {
        hash_record_with_whitespace(data, flags)
    } else {
        hash_record_verbatim(data)
    }
}

/// The number of bits for a hash table with at least `size` buckets, at
/// least 1 (`xdl_hashbits`).
///
/// # Arguments
///
/// * `size`: the number of buckets wanted.
pub fn hashbits(size: u32) -> u32 {
    let (mut val, mut bits) = (1u32, 0);
    while val < size && bits < u32::BITS {
        val <<= 1;
        bits += 1;
    }
    bits.max(1)
}

/// Append `val` in decimal (`xdl_num_out`).
///
/// **A negative number has its sign after the digits** (`-12` is written
/// `12-`), as in git, which writes the sign first into a buffer it fills
/// from the end. Hunk headers never hold a negative number.
///
/// # Arguments
///
/// * `out`: where to append it.
/// * `val`: the number.
pub fn push_num(out: &mut Vec<u8>, val: i64) {
    out.extend_from_slice(val.unsigned_abs().to_string().as_bytes());
    if val < 0 {
        out.push(b'-');
    }
}

/// A unified diff hunk header, `@@ -1,2 +1,3 @@ func`, as git writes it
/// into a 128-byte buffer: the function name is cut to fit.
fn format_hunk_hdr(
    old_begin: i64,
    old_nr: i64,
    new_begin: i64,
    new_nr: i64,
    func: &[u8],
) -> Vec<u8> {
    const BUF_SIZE: usize = 128;
    let mut buf = b"@@ -".to_vec();
    push_num(&mut buf, old_begin);
    if old_nr != 1 {
        buf.push(b',');
        push_num(&mut buf, old_nr);
    }
    buf.extend_from_slice(b" +");
    push_num(&mut buf, new_begin);
    if new_nr != 1 {
        buf.push(b',');
        push_num(&mut buf, new_nr);
    }
    buf.extend_from_slice(b" @@");
    if !func.is_empty() {
        buf.push(b' ');
        let room = BUF_SIZE - buf.len() - 1;
        buf.extend_from_slice(&func[..func.len().min(room)]);
    }
    buf.push(b'\n');
    buf
}

/// Start a hunk covering lines `s1` to `s1 + c1 - 1` of the old file and
/// `s2` to `s2 + c2 - 1` of the new one, counting from 1
/// (`xdl_emit_hunk_hdr`). An empty side is reported as starting on the line
/// before.
///
/// # Arguments
///
/// * `s1`, `c1`: the first line and line count in the old file.
/// * `s2`, `c2`: the same in the new file.
/// * `func`: the function name for the header, possibly empty.
/// * `ecb`: where to write it.
pub fn emit_hunk_hdr<E: Emit + ?Sized>(
    s1: i64,
    c1: i64,
    s2: i64,
    c2: i64,
    func: &[u8],
    ecb: &mut E,
) -> Result<(), E::Error> {
    let start = |s: i64, c: i64| if c != 0 { s } else { s - 1 };
    ecb.hunk(start(s1, c1), c1, start(s2, c2), c2, func)
}
