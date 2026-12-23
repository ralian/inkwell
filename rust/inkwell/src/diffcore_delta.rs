//! Approximate change counting for rename and break detection, from
//! `git/diffcore-delta.c`.
//!
//! A buffer is cut into spans that end at a newline or after 64 bytes, and
//! the bytes of each span are counted under a hash of the span.
//! `plan/diffcore-delta.md` lists what replaces the C machinery.

use std::borrow::Cow;
use std::collections::HashMap;

const HASHBASE: u32 = 107_927;
const MAX_SPAN: usize = 64;

/// Bytes per span hash of one buffer (`hash_chars`).
///
/// Build it once per buffer and pass it to [`count_changes`] for each pair:
/// that is what git's `src_count_p` and `dst_count_p` cache.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpanCounts(HashMap<u32, usize>);

impl SpanCounts {
    /// Count the spans of `data`.
    ///
    /// - `data`: the buffer's contents.
    /// - `is_text`: whether the buffer is text (`!diff_filespec_is_binary`).
    ///   In text, the CR of each CRLF is not counted.
    pub fn new(data: &[u8], is_text: bool) -> Self {
        let mut counts = HashMap::new();
        for line in data.split_inclusive(|&c| c == b'\n') {
            let line = match line.strip_suffix(b"\r\n") {
                Some(body) if is_text => Cow::Owned([body, b"\n"].concat()),
                _ => Cow::Borrowed(line),
            };
            for span in line.chunks(MAX_SPAN) {
                *counts.entry(span_hash(span)).or_default() += span.len();
            }
        }
        SpanCounts(counts)
    }
}

/// How much of a destination buffer a source buffer accounts for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Changes {
    /// Bytes of the source that also appear in the destination.
    pub src_copied: usize,
    /// Bytes of the destination that do not come from the source.
    pub literal_added: usize,
}

/// Compare the spans of two buffers (`diffcore_count_changes`).
///
/// - `src`: the spans of the source buffer.
/// - `dst`: the spans of the destination buffer.
pub fn count_changes(src: &SpanCounts, dst: &SpanCounts) -> Changes {
    let src_copied = src
        .0
        .iter()
        .map(|(hash, &n)| n.min(dst.0.get(hash).copied().unwrap_or(0)))
        .sum();
    let literal_added = dst.0.values().sum::<usize>() - src_copied;
    Changes {
        src_copied,
        literal_added,
    }
}

fn span_hash(span: &[u8]) -> u32 {
    let (accum1, accum2) = span.iter().fold((0u32, 0u32), |(a1, a2), &c| {
        (
            ((a1 << 7) ^ (a2 >> 25)).wrapping_add(u32::from(c)),
            (a2 << 7) ^ (a1 >> 25),
        )
    });
    accum1.wrapping_add(accum2.wrapping_mul(0x61)) % HASHBASE
}
