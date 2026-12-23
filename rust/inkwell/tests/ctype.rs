//! Git `ctype` classification, matching `git/t/unit-tests/u-ctype.c` and the
//! C macros. The standard-library `u8` methods that replace git classes are
//! checked against C too.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use inkwell::ctype::*;

const PUNCT: &[u8] = b"!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";
const ALNUM: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

fn assert_class(class: fn(u8) -> bool, members: &[u8]) {
    for i in 0..=255u8 {
        let actual = class(i);
        let expect = members.contains(&i);
        assert_eq!(
            actual, expect,
            "0x{i:02x} is classified incorrectly: expected {expect}, got {actual}"
        );
    }
}

#[test]
fn is_space_matches_git() {
    assert_class(is_space, b" \n\r\t");
}

#[test]
fn is_print_matches_git() {
    assert_class(is_print, &[ALNUM, PUNCT, b" "].concat());
}

#[test]
fn is_glob_special_matches_git() {
    assert_class(is_glob_special, b"*?[\\");
}

#[test]
fn is_regex_special_matches_git() {
    assert_class(is_regex_special, b"$()*+.?[\\^{|");
}

#[test]
fn is_pathspec_magic_matches_git() {
    assert_class(is_pathspec_magic, b"!\"#%&',-/:;<=>@_`~");
}

#[test]
fn classifiers_and_std_match_c() {
    let git = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../git");
    assert!(
        git.is_dir(),
        "git sources not found at {}; the C sources must be checked out next to rust/",
        git.display()
    );

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("ctype_probe");
    fs::create_dir_all(&tmp).unwrap();
    let src = tmp.join("ctype_probe.c");
    let bin = tmp.join("ctype_probe");
    fs::write(&src, C_PROBE).unwrap();

    let cc = env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    let status = Command::new(&cc)
        .arg(format!("-I{}", git.display()))
        .arg("-o")
        .arg(&bin)
        .arg(&src)
        .arg(git.join("ctype.c"))
        .arg(git.join("hex-ll.c"))
        .status()
        .unwrap_or_else(|e| panic!("failed to run {cc}: {e}"));
    assert!(status.success(), "{cc} failed to compile the ctype probe");

    let output = Command::new(&bin).output().expect("run ctype probe");
    assert!(output.status.success(), "ctype probe failed");
    let stdout = String::from_utf8(output.stdout).expect("probe stdout");

    let mut lines = stdout.lines();
    for i in 0..=255u8 {
        let line = lines
            .next()
            .unwrap_or_else(|| panic!("probe output ended at byte {i}"));
        let cols: Vec<i32> = line
            .split_whitespace()
            .map(|s| s.parse().expect("probe integer"))
            .collect();
        assert_eq!(cols.len(), 17, "byte {i}: {line}");
        assert_eq!(cols[0], i as i32);
        let rust = [
            i.is_ascii() as i32,
            is_space(i) as i32,
            i.is_ascii_digit() as i32,
            i.is_ascii_alphabetic() as i32,
            i.is_ascii_alphanumeric() as i32,
            is_print(i) as i32,
            i.is_ascii_lowercase() as i32,
            i.is_ascii_uppercase() as i32,
            is_glob_special(i) as i32,
            is_regex_special(i) as i32,
            i.is_ascii_control() as i32,
            i.is_ascii_punctuation() as i32,
            i.is_ascii_hexdigit() as i32,
            is_pathspec_magic(i) as i32,
            i.to_ascii_lowercase() as i32,
            i.to_ascii_uppercase() as i32,
        ];
        for (name, (r, c)) in NAMES.iter().zip(rust.iter().zip(&cols[1..])) {
            assert_eq!(r, c, "{name}({i})");
        }
    }
    assert!(lines.next().is_none(), "extra probe output");
}

const NAMES: [&str; 16] = [
    "isascii",
    "isspace",
    "isdigit",
    "isalpha",
    "isalnum",
    "isprint",
    "islower",
    "isupper",
    "is_glob_special",
    "is_regex_special",
    "iscntrl",
    "ispunct",
    "isxdigit",
    "is_pathspec_magic",
    "tolower",
    "toupper",
];

const C_PROBE: &str = r#"
#include "git-compat-util.h"
#include <stdio.h>

int main(void)
{
	int i;
	for (i = 0; i < 256; i++) {
		printf("%d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d\n",
		       i,
		       !!isascii(i),
		       !!isspace(i),
		       !!isdigit(i),
		       !!isalpha(i),
		       !!isalnum(i),
		       !!isprint(i),
		       !!islower(i),
		       !!isupper(i),
		       !!is_glob_special(i),
		       !!is_regex_special(i),
		       !!iscntrl(i),
		       !!ispunct(i),
		       !!isxdigit(i),
		       !!is_pathspec_magic(i),
		       tolower(i),
		       toupper(i));
	}
	return 0;
}
"#;
