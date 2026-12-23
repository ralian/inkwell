//! Plain SHA-1 from the `sha1` crate, matching git's `block-sha1`.
//! SHA1DC is a different algorithm and is not covered here.

use std::fmt::Write as _;
use std::path::PathBuf;

use layout_check::Probe;
use sha1::{Digest, Sha1};

/// SHA-1 vectors from `git/t/unit-tests/u-hash.c`.
const CASES: &[&[u8]] = &[
    b"",
    b"a",
    b"abc",
    b"message digest",
    b"abcdefghijklmnopqrstuvwxyz",
    b"blob 0\0",
    b"blob 3\0abc",
    b"tree 0\0",
    b"hello world",
];

const HASH_HELPERS: &str = r#"
#include "block-sha1/sha1.h"

static int blk_sha1_byte(const void *data, size_t len, int k)
{
	blk_SHA_CTX ctx;
	unsigned char hash[20];
	blk_SHA1_Init(&ctx);
	blk_SHA1_Update(&ctx, data, len);
	blk_SHA1_Final(hash, &ctx);
	return hash[k];
}

static int blk_sha1_split_byte(const void *data, size_t len, size_t split, int k)
{
	blk_SHA_CTX ctx;
	unsigned char hash[20];
	blk_SHA1_Init(&ctx);
	blk_SHA1_Update(&ctx, data, split);
	blk_SHA1_Update(&ctx, (const char *)data + split, len - split);
	blk_SHA1_Final(hash, &ctx);
	return hash[k];
}

static int blk_sha1_repeat_byte(int byte, size_t n, int k)
{
	blk_SHA_CTX ctx;
	unsigned char hash[20];
	unsigned char buf[64];
	size_t i;
	blk_SHA1_Init(&ctx);
	memset(buf, byte, sizeof(buf));
	for (i = 0; i + sizeof(buf) <= n; i += sizeof(buf))
		blk_SHA1_Update(&ctx, buf, sizeof(buf));
	if (i < n)
		blk_SHA1_Update(&ctx, buf, n - i);
	blk_SHA1_Final(hash, &ctx);
	return hash[k];
}
"#;

/// A C string literal for `bytes`. Bytes other than printable ASCII, `"` and
/// `\` are written as three-digit octal escapes, which cannot run into the
/// next character.
fn c_str(bytes: &[u8]) -> String {
    let mut s = String::from("\"");
    for &b in bytes {
        if b.is_ascii_graphic() && b != b'"' && b != b'\\' || b == b' ' {
            s.push(char::from(b));
        } else {
            write!(s, "\\{b:03o}").unwrap();
        }
    }
    s.push('"');
    s
}

fn probe_bytes(probe: &mut Probe, expr: impl Fn(usize) -> String, hash: &[u8]) {
    hash.iter().enumerate().for_each(|(k, b)| {
        probe.constant(&expr(k), *b);
    });
}

#[test]
fn known_sha1_vectors() {
    assert_eq!(
        hex(Sha1::digest(b"")),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        hex(Sha1::digest(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        hex(Sha1::digest(b"blob 3\0abc")),
        "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f"
    );
}

#[test]
fn clone_continues_independently() {
    let mut hasher = Sha1::new();
    hasher.update(b"hello ");
    let mut cloned = hasher.clone();
    hasher.update(b"world");
    cloned.update(b"world");
    assert_eq!(hasher.finalize(), cloned.finalize());
}

#[test]
fn crate_matches_block_sha1() {
    let git = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git");
    let mut probe = Probe::new("block_sha1_probe");
    probe
        .include_dir(&git)
        .cflag(git.join("block-sha1/sha1.c").to_str().expect("UTF-8 path"))
        .header("git-compat-util.h")
        .prelude(HASH_HELPERS);

    for case in CASES {
        let hash = Sha1::digest(case);
        let lit = c_str(case);
        let len = case.len();
        probe_bytes(
            &mut probe,
            |k| format!("blk_sha1_byte({lit}, {len}, {k})"),
            hash.as_slice(),
        );

        [0, 1, len / 2, len.saturating_sub(1), len]
            .into_iter()
            .filter(|&split| split <= len)
            .for_each(|split| {
                let mut hasher = Sha1::new();
                hasher.update(&case[..split]);
                hasher.update(&case[split..]);
                probe_bytes(
                    &mut probe,
                    |k| format!("blk_sha1_split_byte({lit}, {len}, {split}, {k})"),
                    hasher.finalize().as_slice(),
                );
            });
    }

    for n in [63usize, 64, 65, 1_000_000] {
        let hash = Sha1::digest(vec![b'a'; n]);
        probe_bytes(
            &mut probe,
            |k| format!("blk_sha1_repeat_byte('a', {n}, {k})"),
            hash.as_slice(),
        );
    }

    probe.run();
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").unwrap();
        s
    })
}
