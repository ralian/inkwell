//! Git's three variable-length integer formats, checked against the C code
//! that reads and writes them: `git/varint.c`, `get_delta_hdr_size` in
//! `git/delta.h`, `unpack_object_header_buffer` in `git/packfile.c` and
//! `encode_in_pack_object_header` in `git/pack-write.c`.

mod common;

use common::{Rng, git_dir};
use inkwell::varint::{
    decode_object_header, decode_size, decode_varint, push_object_header, push_size, push_varint,
};
use layout_check::{Probe, c_string};

/// `die` and `error` stubs for the overflow checks in `git-compat-util.h`
/// and the copied C functions, which only call them on bad input.
const STUBS: &str = "#undef error
NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

int error(const char *err UNUSED, ...)
{
	return -1;
}";

/// Wrappers that return one result of each C function, selected by `what`,
/// as a `long long`:
///
/// * `ev(v, k)`: byte `k` of `encode_varint(v)`, or its length for `k < 0`.
/// * `dv(s, what)`: `decode_varint(s)`: the value (0) or bytes used (1).
/// * `ds(s, len, what)`: `get_delta_hdr_size`: the value (0) or bytes used (1).
/// * `eh(t, v, k)`: byte `k` of `encode_in_pack_object_header(t, v)`, or its
///   length for `k < 0`.
/// * `oh(s, len, what)`: `unpack_object_header_buffer`: bytes used (0), type
///   (1) or size (2).
const WRAPPERS: &str = "static long long ev(unsigned long long v, int k)
{
	unsigned char buf[16];
	int n = encode_varint(v, buf);
	return k < 0 ? n : buf[k];
}

static long long dv(const char *s, int what)
{
	const unsigned char *p = (const unsigned char *)s;
	unsigned long long v = decode_varint(&p);
	return what ? (long long)(p - (const unsigned char *)s) : (long long)v;
}

static long long ds(const char *s, size_t len, int what)
{
	const unsigned char *p = (const unsigned char *)s;
	size_t v = get_delta_hdr_size(&p, p + len);
	return what ? (long long)(p - (const unsigned char *)s) : (long long)v;
}

static long long eh(int t, unsigned long long v, int k)
{
	unsigned char buf[MAX_PACK_OBJECT_HEADER];
	int n = encode_in_pack_object_header(buf, sizeof(buf), t, v);
	return k < 0 ? n : buf[k];
}

static long long oh(const char *s, size_t len, int what)
{
	enum object_type type;
	size_t size;
	size_t used = unpack_object_header_buffer((const unsigned char *)s, len, &type, &size);
	return what == 0 ? (long long)used : what == 1 ? (long long)type : (long long)size;
}";

/// The definition of the C function whose definition starts with
/// `signature`, copied out of `source`.
fn c_function(source: &str, signature: &str) -> String {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} not found"));
    let end = start + source[start..].find("\n}\n").expect("end of function") + 3;
    source[start..end].to_owned()
}

/// A C `long long` holding `v`, as the probe prints it.
fn ll(v: u64) -> i128 {
    i128::from(v as i64)
}

/// Values at every bit length and around every offset-varint length change,
/// plus random ones of every bit length.
fn values() -> Vec<u64> {
    let mut rng = Rng::new(0x5eed_1e55);
    let powers = (0..64).flat_map(|b| {
        let p = 1u64 << b;
        [p - 1, p, p + 1]
    });
    let varint_steps = (1..10u32)
        .scan(0u64, |sum, k| {
            *sum = sum.saturating_add(128u64.saturating_pow(k));
            Some(*sum)
        })
        .flat_map(|s| [s - 1, s, s.saturating_add(1)]);
    let random = (1..=64u32).flat_map(|bits| {
        (0..4)
            .map(|_| rng.below(usize::MAX) as u64 | 1 << (bits - 1))
            .map(move |v| if bits == 64 { v } else { v & ((1 << bits) - 1) })
            .collect::<Vec<_>>()
    });
    let mut all: Vec<u64> = [0, u64::MAX, u64::MAX - 1]
        .into_iter()
        .chain(powers)
        .chain(varint_steps)
        .chain(random)
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn encode(push: fn(&mut Vec<u8>, u64) -> usize, v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    assert_eq!(push(&mut out, v), out.len());
    out
}

#[test]
fn round_trips() {
    for v in values() {
        let bytes = encode(push_varint, v);
        assert_eq!(decode_varint(&bytes), Some((v, bytes.len())), "varint {v}");
        let bytes = encode(push_size, v);
        assert_eq!(decode_size(&bytes), Some((v, bytes.len())), "size {v}");
        for t in 1..=7 {
            let mut bytes = Vec::new();
            assert_eq!(push_object_header(&mut bytes, t, v), Some(bytes.len()));
            let decoded = decode_object_header(&bytes);
            if v >> 60 == 0 {
                assert_eq!(decoded, Some((t, v, bytes.len())), "header {t} {v}");
            } else {
                assert_eq!((bytes.len(), decoded), (10, None), "header {t} {v}");
            }
        }
    }
}

#[test]
fn every_varint_is_the_only_encoding_of_its_value() {
    let two_byte: Vec<u64> = (0x80..=0xffu8)
        .flat_map(|a| (0..0x80u8).map(move |b| decode_varint(&[a, b]).unwrap().0))
        .collect();
    assert_eq!(two_byte, (128..=16_511).collect::<Vec<_>>());
}

#[test]
fn bad_input_is_rejected() {
    assert_eq!(decode_varint(&[]), None);
    assert_eq!(decode_varint(&[0x80, 0x80]), None);
    assert_eq!(
        decode_varint(&[0xff; 9].iter().chain(&[0x7f]).copied().collect::<Vec<_>>()),
        None
    );
    assert_eq!(decode_size(&[]), None);
    assert_eq!(decode_size(&[0xff, 0xff]), None);
    assert_eq!(decode_size(&[[0xff; 9].as_slice(), &[0x02]].concat()), None);
    assert_eq!(
        decode_size(&[[0x80; 12].as_slice(), &[0x00]].concat()),
        Some((0, 13))
    );
    assert_eq!(decode_object_header(&[]), None);
    assert_eq!(decode_object_header(&[0x80; 9]), None);
    for t in [0, 8, 255] {
        let mut out = vec![0xaa];
        assert_eq!(push_object_header(&mut out, t, 1), None);
        assert_eq!(out, [0xaa]);
    }
}

#[test]
fn encoders_append() {
    let mut out = vec![0xaa];
    push_varint(&mut out, 128);
    push_size(&mut out, 128);
    push_object_header(&mut out, 3, 100);
    assert_eq!(out, [0xaa, 0x80, 0x00, 0x80, 0x01, 0xb4, 0x06]);
}

/// Encodings to decode with both C and Rust: random byte strings, the
/// encodings of [`values`], and some that overflow.
fn inputs(encodings: impl Iterator<Item = Vec<u8>>) -> Vec<Vec<u8>> {
    let mut rng = Rng::new(0x00de_c0de);
    let random = (0..300).map(|_| {
        let len = 1 + rng.below(14);
        rng.bytes(len)
    });
    let overflow = (8..14).flat_map(|n| {
        [0x80, 0xff, 0x81]
            .map(|b| [vec![b; n], vec![0x01]].concat())
            .into_iter()
            .chain([[vec![0xff; n], vec![0x7f]].concat()])
    });
    encodings.chain(random).chain(overflow).collect()
}

#[test]
fn matches_c() {
    let git = git_dir();
    let packfile = std::fs::read_to_string(git.join("packfile.c")).expect("read packfile.c");
    let pack_write = std::fs::read_to_string(git.join("pack-write.c")).expect("read pack-write.c");
    let mut probe = Probe::new("varint_probe");
    probe
        .include_dir(&git)
        .cflag(git.join("varint.c").to_str().expect("UTF-8 path"))
        .header("git-compat-util.h")
        .header("varint.h")
        .header("delta.h")
        .header("object.h")
        .header("pack.h")
        .prelude(STUBS)
        .prelude(&c_function(
            &packfile,
            "size_t unpack_object_header_buffer(",
        ))
        .prelude(&c_function(
            &pack_write,
            "int encode_in_pack_object_header(",
        ))
        .prelude(WRAPPERS);

    for v in values() {
        let bytes = encode(push_varint, v);
        probe.constant(&format!("ev({v}ULL, -1)"), bytes.len() as i128);
        for (k, b) in bytes.iter().enumerate() {
            probe.constant(&format!("ev({v}ULL, {k})"), *b);
        }
        for t in 1..=7u8 {
            let mut bytes = Vec::new();
            push_object_header(&mut bytes, t, v);
            probe.constant(&format!("eh({t}, {v}ULL, -1)"), bytes.len() as i128);
            for (k, b) in bytes.iter().enumerate() {
                probe.constant(&format!("eh({t}, {v}ULL, {k})"), *b);
            }
        }
    }

    // C's decode_varint and get_delta_hdr_size do not stop at the end of the
    // buffer, so they only get complete encodings. The probe's string
    // literals end in a NUL, which completes any input for decode_varint.
    let varints = inputs(values().into_iter().map(|v| encode(push_varint, v)));
    for input in varints
        .iter()
        .filter(|i| i.last().is_some_and(|b| b & 0x80 == 0))
    {
        let (v, used) = decode_varint(input).unwrap_or((0, 0));
        let s = c_string(input);
        probe.constant(&format!("dv({s}, 0)"), ll(v));
        probe.constant(&format!("dv({s}, 1)"), used as i128);
    }

    // get_delta_hdr_size dies on overflow, so overflowing sizes are only
    // checked in Rust (bad_input_is_rejected).
    let sizes = inputs(values().into_iter().map(|v| encode(push_size, v)));
    for input in sizes.iter() {
        let Some((v, used)) = decode_size(input) else {
            continue;
        };
        let s = c_string(input);
        probe.constant(&format!("ds({s}, {}, 0)", input.len()), ll(v));
        probe.constant(&format!("ds({s}, {}, 1)", input.len()), used as i128);
    }

    // unpack_object_header_buffer is given the real length, so truncated and
    // overlong headers are compared too: git reports them as 0 bytes used.
    let headers = inputs(values().into_iter().flat_map(|v| {
        (1..=7).map(move |t| {
            let mut out = Vec::new();
            push_object_header(&mut out, t, v);
            out
        })
    }));
    for input in &headers {
        let s = c_string(input);
        let len = input.len();
        match decode_object_header(input) {
            Some((t, v, used)) => {
                probe.constant(&format!("oh({s}, {len}, 0)"), used as i128);
                probe.constant(&format!("oh({s}, {len}, 1)"), t);
                probe.constant(&format!("oh({s}, {len}, 2)"), ll(v));
            }
            None => {
                probe.constant(&format!("oh({s}, {len}, 0)"), 0);
            }
        }
    }

    probe.run();
}
