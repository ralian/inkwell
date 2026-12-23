//! Git's variable-length integer encodings.
//!
//! Git stores integers in three different variable-length formats. All three
//! split the number into 7-bit groups and use bit 7 (`0x80`) of each byte as
//! a continuation flag: set means another byte follows. They differ in byte
//! order, in whether a `+1` bias is applied, and in what else is packed into
//! the first byte.
//!
//! | Format | Byte order | Extra | Used for | Rust |
//! |---|---|---|---|---|
//! | Offset varint | most significant group first | each continuation adds 1 | `varint.c` (index v4 paths, untracked cache), `OFS_DELTA` base offsets in packs | [`push_varint`], [`decode_varint`] |
//! | Size varint | least significant group first | none (plain LEB128) | the two sizes at the start of every delta | [`push_size`], [`decode_size`] |
//! | Pack object header | least significant group first | object type in bits 4–6 of the first byte, which holds only 4 size bits | the header of every object in a pack | [`push_object_header`], [`decode_object_header`] |
//!
//! Every encoder appends to a `Vec<u8>` and returns the number of bytes it
//! wrote. Every decoder reads from the start of a slice and returns the value
//! with the number of bytes it used, or `None` if the bytes are not a valid
//! encoding. `plan/varint.md` maps these to the C functions and lists where
//! the Rust edge cases differ from git's.

use std::iter::successors;

/// The continuation flag: bit 7 of each byte.
const MORE: u8 = 0x80;
/// The 7 payload bits of each byte.
const PAYLOAD: u8 = 0x7f;

/// The length of the encoding at the start of `buf`: up to and including the
/// first byte without the continuation flag. `None` if every byte has it.
fn encoded_len(buf: &[u8]) -> Option<usize> {
    buf.iter().position(|b| b & MORE == 0).map(|i| i + 1)
}

/// Append `value` as an **offset varint**, git's `encode_varint` from
/// `varint.c`. Returns the number of bytes written (1 to 10).
///
/// This is the format git calls a "varint". The same bytes, written inline,
/// store the distance back to the base object of an `OFS_DELTA` entry in a
/// pack (`builtin/pack-objects.c`), and libgit2's `git_encode_varint` writes
/// it too.
///
/// # Layout
///
/// Groups of 7 bits, **most significant group first**. Every byte but the
/// last has the continuation flag `0x80` set:
///
/// ```text
/// 1ggggggg 1ggggggg ... 0ggggggg
/// ```
///
/// Each continuation byte also stands for **one more than** its bits say:
/// before shifting in the next group, the decoder adds 1. Without that, `80
/// 00` and `00` would both mean 0. With it, `80 00` means 128, so every
/// number has exactly one encoding and no byte is wasted: one byte holds
/// 0–127, two bytes 128–16 511, three bytes 16 512–2 113 663, and so on.
///
/// # Examples
///
/// ```
/// use inkwell::varint::push_varint;
///
/// let encode = |v| {
///     let mut out = Vec::new();
///     push_varint(&mut out, v);
///     out
/// };
/// assert_eq!(encode(0), [0x00]);
/// assert_eq!(encode(127), [0x7f]);
/// assert_eq!(encode(128), [0x80, 0x00]);
/// assert_eq!(encode(16_511), [0xff, 0x7f]);
/// assert_eq!(encode(16_512), [0x80, 0x80, 0x00]);
/// ```
///
/// # Arguments
///
/// * `out`: the buffer to append to.
/// * `value`: the number to encode.
pub fn push_varint(out: &mut Vec<u8>, value: u64) -> usize {
    let groups: Vec<u8> = successors(Some(value), |&v| {
        (v > u64::from(PAYLOAD)).then(|| (v >> 7) - 1)
    })
    .enumerate()
    .map(|(i, v)| {
        if i == 0 {
            v as u8 & PAYLOAD
        } else {
            v as u8 | MORE
        }
    })
    .collect();
    out.extend(groups.iter().rev());
    groups.len()
}

/// Read an **offset varint** from the start of `buf`, git's `decode_varint`
/// from `varint.c`. See [`push_varint`] for the layout.
///
/// Returns the value and the number of bytes it used.
///
/// The same rules read the base offset of an `OFS_DELTA` entry in a pack
/// (`get_delta_base` in `packfile.c`), and libgit2's `git_decode_varint`
/// follows them too.
///
/// # Errors
///
/// Returns `None` if:
///
/// * `buf` ends before a byte without the continuation flag (git reads past
///   the end of its buffer instead), or
/// * the value does not fit in 64 bits. As in git, this is checked before
///   each continuation: adding the `+1` must not wrap, and the result must
///   leave room to shift in 7 more bits. Git returns 0 for this case and does
///   not advance its pointer.
///
/// # Examples
///
/// ```
/// use inkwell::varint::decode_varint;
///
/// assert_eq!(decode_varint(&[0x7f]), Some((127, 1)));
/// assert_eq!(decode_varint(&[0x80, 0x00, 0xaa]), Some((128, 2)));
/// assert_eq!(decode_varint(&[0xff, 0x7f]), Some((16_511, 2)));
/// assert_eq!(decode_varint(&[0x80]), None);
/// ```
///
/// # Arguments
///
/// * `buf`: bytes starting with the encoding. Bytes after it are ignored.
pub fn decode_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let len = encoded_len(buf)?;
    let (&first, rest) = buf[..len].split_first()?;
    rest.iter()
        .try_fold(u64::from(first & PAYLOAD), |val, &b| {
            val.checked_add(1)
                .filter(|v| v >> 57 == 0)
                .map(|v| v << 7 | u64::from(b & PAYLOAD))
        })
        .map(|val| (val, len))
}

/// Append `value` as a **size varint**, the format of the source and target
/// sizes at the start of a delta. Returns the number of bytes written (1 to
/// 10).
///
/// Git writes it inline in `create_delta` (`diff-delta.c`) and reads it with
/// `get_delta_hdr_size` (`delta.h`). This is plain unsigned LEB128.
///
/// # Layout
///
/// Groups of 7 bits, **least significant group first**, with the
/// continuation flag `0x80` on every byte but the last. There is no bias, so
/// unlike [`push_varint`] a number can also be read with redundant trailing
/// `80` groups; the encoder never writes them.
///
/// ```text
/// 1ggggggg 1ggggggg ... 0ggggggg
/// bits 0-6 bits 7-13    highest bits
/// ```
///
/// # Examples
///
/// ```
/// use inkwell::varint::push_size;
///
/// let encode = |v| {
///     let mut out = Vec::new();
///     push_size(&mut out, v);
///     out
/// };
/// assert_eq!(encode(0), [0x00]);
/// assert_eq!(encode(127), [0x7f]);
/// assert_eq!(encode(128), [0x80, 0x01]);
/// assert_eq!(encode(300), [0xac, 0x02]);
/// ```
///
/// # Arguments
///
/// * `out`: the buffer to append to.
/// * `value`: the size to encode.
pub fn push_size(out: &mut Vec<u8>, value: u64) -> usize {
    let start = out.len();
    out.extend(
        successors(Some(value), |&v| (v > u64::from(PAYLOAD)).then_some(v >> 7)).map(|v| {
            if v > u64::from(PAYLOAD) {
                v as u8 | MORE
            } else {
                v as u8
            }
        }),
    );
    out.len() - start
}

/// Read a **size varint** from the start of `buf`, as `get_delta_hdr_size`
/// does in git's `delta.h`. See [`push_size`] for the layout.
///
/// Returns the value and the number of bytes it used.
///
/// # Errors
///
/// Returns `None` if:
///
/// * `buf` ends before a byte without the continuation flag. Git instead
///   stops at the end of the buffer and returns the bits read so far, which
///   later fail its delta size checks.
/// * a group's bits do not fit in 64 bits. Git dies with "size_t overflow"
///   while the shift is under 64, and its behaviour past that is undefined
///   in C. Groups of zero bits are accepted at any position, as in git.
///
/// # Examples
///
/// ```
/// use inkwell::varint::decode_size;
///
/// assert_eq!(decode_size(&[0xac, 0x02]), Some((300, 2)));
/// assert_eq!(decode_size(&[0x80, 0x01, 0xff]), Some((128, 2)));
/// assert_eq!(decode_size(&[0xac]), None);
/// ```
///
/// # Arguments
///
/// * `buf`: bytes starting with the encoding. Bytes after it are ignored.
pub fn decode_size(buf: &[u8]) -> Option<(u64, usize)> {
    let len = encoded_len(buf)?;
    buf[..len]
        .iter()
        .zip((0..).step_by(7))
        .try_fold(0u64, |size, (&b, shift): (&u8, u32)| {
            let bits = u64::from(b & PAYLOAD);
            match bits {
                0 => Some(size),
                _ if shift < 64 && bits <= u64::MAX >> shift => Some(size | bits << shift),
                _ => None,
            }
        })
        .map(|size| (size, len))
}

/// Append a **pack object header**: an object's type and inflated size, as
/// `encode_in_pack_object_header` does in git's `pack-write.c`. Returns the
/// number of bytes written (1 to 10).
///
/// # Layout
///
/// The first byte holds the continuation flag, the 3-bit type and the
/// lowest **4** bits of the size. Every following byte holds 7 more bits of
/// the size, **least significant first**, with the continuation flag on every
/// byte but the last:
///
/// ```text
/// first byte   1ttt ssss    t: type, s: size bits 0-3
/// then         1sss ssss    size bits 4-10
///              ...
/// last         0sss ssss
/// ```
///
/// The type is git's `enum object_type`: 1 commit, 2 tree, 3 blob, 4 tag,
/// 6 `OFS_DELTA`, 7 `REF_DELTA`. Git accepts 5, which is reserved, and so
/// does this function.
///
/// A size of 2⁶⁰ or more takes 10 bytes, which [`decode_object_header`]
/// (like git's reader) rejects.
///
/// # Errors
///
/// Returns `None`, and writes nothing, if `type_code` is not 1–7. Git dies
/// with "bad type".
///
/// # Examples
///
/// ```
/// use inkwell::varint::push_object_header;
///
/// let mut out = Vec::new();
/// assert_eq!(push_object_header(&mut out, 3, 100), Some(2));
/// assert_eq!(out, [0xb4, 0x06]); // blob, 100 bytes: 4 + (6 << 4)
///
/// let mut out = Vec::new();
/// assert_eq!(push_object_header(&mut out, 1, 10), Some(1));
/// assert_eq!(out, [0x1a]); // commit, 10 bytes
///
/// assert_eq!(push_object_header(&mut Vec::new(), 0, 10), None);
/// ```
///
/// # Arguments
///
/// * `out`: the buffer to append to.
/// * `type_code`: the object type, 1–7.
/// * `size`: the object's size before compression.
pub fn push_object_header(out: &mut Vec<u8>, type_code: u8, size: u64) -> Option<usize> {
    if !(1..=7).contains(&type_code) {
        return None;
    }
    let first = type_code << 4 | (size & 0xf) as u8;
    let groups: Vec<u8> = std::iter::once(first)
        .chain(
            successors(Some(size >> 4), |&s| Some(s >> 7))
                .take_while(|&s| s != 0)
                .map(|s| s as u8 & PAYLOAD),
        )
        .collect();
    let last = groups.len() - 1;
    out.extend(
        groups
            .iter()
            .enumerate()
            .map(|(i, &g)| if i < last { g | MORE } else { g }),
    );
    Some(groups.len())
}

/// Read a **pack object header** from the start of `buf`, as
/// `unpack_object_header_buffer` does in git's `packfile.c`. See
/// [`push_object_header`] for the layout.
///
/// Returns the type code, the size and the number of bytes used. The type is
/// bits 4–6 of the first byte and is **not checked**: as in git, 0 and 5 are
/// returned like any other, and the caller decides what is valid.
///
/// # Errors
///
/// Returns `None` if:
///
/// * `buf` ends before a byte without the continuation flag, or
/// * the header is longer than 9 bytes. Git stops before a shift past 57
///   bits, so sizes are limited to 60 bits even though the encoder can
///   write larger ones.
///
/// Git reports both as "bad object header" and returns 0 bytes used.
///
/// # Examples
///
/// ```
/// use inkwell::varint::decode_object_header;
///
/// assert_eq!(decode_object_header(&[0xb4, 0x06]), Some((3, 100, 2)));
/// assert_eq!(decode_object_header(&[0x1a, 0xff]), Some((1, 10, 1)));
/// assert_eq!(decode_object_header(&[0xb4]), None);
/// ```
///
/// # Arguments
///
/// * `buf`: bytes starting with the header. Bytes after it are ignored.
pub fn decode_object_header(buf: &[u8]) -> Option<(u8, u64, usize)> {
    let len = encoded_len(buf).filter(|&len| len <= 9)?;
    let (&first, rest) = buf[..len].split_first()?;
    let size = rest
        .iter()
        .zip((4..).step_by(7))
        .fold(u64::from(first & 0xf), |size, (&b, shift)| {
            size | u64::from(b & PAYLOAD) << shift
        });
    Some((first >> 4 & 7, size, len))
}
