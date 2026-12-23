//! Git `hex-ll` helpers, matching `git/hex-ll.c` and `git/hex-ll.h`.
//! `char::from(c).to_digit(16)` replaces `hexval` and is checked against C too.

use std::fmt::Write as _;
use std::path::PathBuf;

use inkwell::hex_ll::{hex_to_bytes, hex2chr};
use layout_check::Probe;

#[test]
fn hex2chr_decodes_pairs() {
    assert_eq!(hex2chr(b"00"), Some(0));
    assert_eq!(hex2chr(b"ff"), Some(0xff));
    assert_eq!(hex2chr(b"FF"), Some(0xff));
    assert_eq!(hex2chr(b"aF"), Some(0xaf));
    assert_eq!(hex2chr(b"0g"), None);
    assert_eq!(hex2chr(b"g0"), None);
    assert_eq!(hex2chr(b"0"), None);
    assert_eq!(hex2chr(b""), None);
}

#[test]
fn hex_to_bytes_decodes_and_rejects() {
    let mut out = [0u8; 4];
    assert_eq!(hex_to_bytes(&mut out, b"deadbeef"), Some(()));
    assert_eq!(out, [0xde, 0xad, 0xbe, 0xef]);

    assert_eq!(hex_to_bytes(&mut out, b"DEADBEEF"), Some(()));
    assert_eq!(out, [0xde, 0xad, 0xbe, 0xef]);

    assert_eq!(hex_to_bytes(&mut [], b""), Some(()));

    out = [0xaa; 4];
    assert_eq!(hex_to_bytes(&mut out, b"deadbeeg"), None);
    assert_eq!(out[..3], [0xde, 0xad, 0xbe]);

    assert_eq!(hex_to_bytes(&mut out, b"dead"), None);
}

/// Inputs for `hex2chr`, checked against C.
const HEX2CHR_CASES: &[&[u8]] = &[
    b"00", b"ff", b"FF", b"aF", b"9a", b"0g", b"g0", b"0", b"", b"zz", b" 0", b"0 ",
];

/// Inputs `(hex, len)` for `hex_to_bytes`, checked against C. C does not check
/// the input length, so `hex` must hold at least `2 * len` bytes, and `len`
/// must fit the probe's 8-byte buffer.
const HEX_TO_BYTES_CASES: &[(&[u8], usize)] = &[
    (b"", 0),
    (b"deadbeef", 4),
    (b"DEADBEEF", 4),
    (b"00ffA5", 3),
    (b"0g", 1),
    (b"000g", 2),
    (b"zz", 1),
    (b"abc", 1),
];

/// `htb(hex, len, -1)` is the status of `hex_to_bytes` into a zeroed buffer;
/// `htb(hex, len, k)` is byte `k` of that buffer afterwards.
const HTB: &str = "static int htb(const char *hex, size_t len, long k)
{
	unsigned char binary[8] = {0};
	int rc = hex_to_bytes(binary, hex, len);
	return k < 0 ? rc : binary[k];
}";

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

#[test]
fn helpers_and_std_match_c() {
    let git = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git");
    let mut probe = Probe::new("hex_ll_probe");
    probe
        .include_dir(&git)
        .cflag(git.join("hex-ll.c").to_str().expect("UTF-8 path"))
        .header("git-compat-util.h")
        .header("hex-ll.h")
        .prelude(HTB);

    for i in 0..=255u8 {
        let rust = char::from(i).to_digit(16).map_or(-1, i128::from);
        probe.constant(&format!("hexval_table[{i}]"), rust);
    }

    for case in HEX2CHR_CASES {
        let rust = hex2chr(case).map_or(-1, i128::from);
        probe.constant(&format!("hex2chr({})", c_str(case)), rust);
    }

    for &(hex, len) in HEX_TO_BYTES_CASES {
        assert!(hex.len() >= 2 * len && len <= 8, "bad case {hex:?}, {len}");
        let mut rust = vec![0u8; len];
        let status = hex_to_bytes(&mut rust, hex).map_or(-1, |()| 0);
        let hex = c_str(hex);
        probe.constant(&format!("htb({hex}, {len}, -1)"), status);
        for (k, b) in rust.iter().enumerate() {
            probe.constant(&format!("htb({hex}, {len}, {k})"), *b);
        }
    }

    probe.run();
}
