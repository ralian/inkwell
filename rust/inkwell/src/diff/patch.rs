//! Apply a delta from [`super::delta`], from `git/patch-delta.c` and
//! `git/delta.h`.

use crate::varint::decode_size;

/// Smallest possible delta (`DELTA_SIZE_MIN`): two size headers.
const MIN_SIZE: usize = 4;

/// Rebuild the target from `src` and `delta` (`patch_delta`).
///
/// - `src`: the source buffer the delta copies from.
/// - `delta`: copy and insert opcodes, as produced by [`super::delta`].
///
/// Returns `None` if the delta is truncated, uses a reserved opcode, copies
/// outside `src`, or does not rebuild exactly the size in its header.
pub fn patch(src: &[u8], delta: &[u8]) -> Option<Vec<u8>> {
    if delta.len() < MIN_SIZE {
        return None;
    }
    let (src_size, n) = decode_size(delta)?;
    let mut rest = delta.get(n..)?;
    if src_size != src.len() as u64 {
        return None;
    }
    let (dst_size, n) = decode_size(rest)?;
    rest = rest.get(n..)?;
    let dst_size = usize::try_from(dst_size).ok()?;
    // `dst_size` is untrusted, so it does not decide the allocation alone.
    let mut out = Vec::with_capacity(dst_size.min(src.len() + delta.len()));

    while let Some((&cmd, tail)) = rest.split_first() {
        rest = tail;
        if cmd & 0x80 != 0 {
            let (off, size, next) = copy_fields(cmd, rest)?;
            rest = next;
            let size = if size == 0 { 0x10000 } else { size };
            let end = off.checked_add(size)?;
            if end > src.len() || size > dst_size.saturating_sub(out.len()) {
                return None;
            }
            out.extend_from_slice(&src[off..end]);
        } else if cmd != 0 {
            let n = usize::from(cmd);
            if n > dst_size.saturating_sub(out.len()) || n > rest.len() {
                return None;
            }
            out.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
        } else {
            return None;
        }
    }

    (out.len() == dst_size).then_some(out)
}

fn copy_fields(cmd: u8, mut rest: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut take = |bit: u8, shift: u32| -> Option<usize> {
        if cmd & bit == 0 {
            return Some(0);
        }
        let (&byte, tail) = rest.split_first()?;
        rest = tail;
        Some(usize::from(byte) << shift)
    };
    let off = take(0x01, 0)? | take(0x02, 8)? | take(0x04, 16)? | take(0x08, 24)?;
    let size = take(0x10, 0)? | take(0x20, 8)? | take(0x40, 16)?;
    Some((off, size, rest))
}
