//! Config and environment parsing, matching `git/parse.c`.
//!
//! A C program built from `parse.c` runs every `git_parse_*` function on
//! each input; `inkwell::parse` must give the same result, the same error
//! (`EINVAL` or `ERANGE`) and the same value.

mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use common::{Rng, git_dir};
use inkwell::parse::{self, EnvError, Error};

/// For each line of stdin, prints `ok errno value` for each number parser,
/// then the two boolean parsers' results.
const C_PROGRAM: &str = r#"#include "git-compat-util.h"
#include "parse.h"

NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

NORETURN void BUG_fl(const char *file UNUSED, int line UNUSED,
		     const char *fmt UNUSED, ...)
{
	abort();
}

#define P(call, fmt, v) do { \
	errno = 0; \
	r = call; \
	printf("%d %d " fmt " ", r, r ? 0 : errno, r ? v : 0); \
} while (0)

int main(void)
{
	char line[8192];

	while (fgets(line, sizeof(line), stdin)) {
		intmax_t s;
		uintmax_t u;
		int i, r;
		int64_t i64;
		unsigned int ui;
		unsigned long ul;
		ssize_t ss;
		size_t sz;
		double d;

		line[strcspn(line, "\n")] = 0;
		P(git_parse_signed(line, &s, INTMAX_MAX), "%jd", s);
		P(git_parse_signed(line, &s, 1000), "%jd", s);
		P(git_parse_unsigned(line, &u, UINTMAX_MAX), "%ju", u);
		P(git_parse_unsigned(line, &u, 5000), "%ju", u);
		P(git_parse_int(line, &i), "%d", i);
		P(git_parse_int64(line, &i64), "%jd", (intmax_t)i64);
		P(git_parse_uint(line, &ui), "%u", ui);
		P(git_parse_ulong(line, &ul), "%lu", ul);
		P(git_parse_ssize_t(line, &ss), "%zd", ss);
		P(git_parse_size_t(line, &sz), "%zu", sz);
		errno = 0;
		r = git_parse_double(line, &d);
		printf("%d %d %a ", r, r ? 0 : errno, r ? d : 0.0);
		printf("%d %d\n", git_parse_maybe_bool_text(line),
		       git_parse_maybe_bool(line));
	}
	return 0;
}
"#;

fn c_results(inputs: &[Vec<u8>]) -> Vec<String> {
    let git = git_dir();
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let (src, bin) = (tmp.join("parse_probe.c"), tmp.join("parse_probe"));
    std::fs::write(&src, C_PROGRAM).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    let out = Command::new(&cc)
        .arg("-DNO_GETTEXT")
        .arg(format!("-I{}", git.display()))
        .arg("-o")
        .arg(&bin)
        .arg(&src)
        .arg(git.join("parse.c"))
        .output()
        .unwrap_or_else(|e| panic!("failed to run {cc}: {e}"));
    assert!(
        out.status.success(),
        "{cc} failed to compile the parse probe:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let input: Vec<u8> = inputs
        .iter()
        .flat_map(|i| [i.as_slice(), b"\n"].concat())
        .collect();
    let mut child = Command::new(&bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run parse probe");
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&input).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(out.status.success(), "parse probe failed");
    let lines: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.len(), inputs.len());
    lines
}

/// One parser's result as the C program prints it.
fn show<T: ToString>(result: Result<T, Error>) -> String {
    match result {
        Ok(v) => format!("1 0 {}", v.to_string()),
        Err(Error::Invalid) => "0 22 0".to_owned(),
        Err(Error::OutOfRange) => "0 34 0".to_owned(),
    }
}

/// `%a` as glibc prints a double.
fn hex(d: f64) -> String {
    if d.is_nan() {
        return if d.is_sign_negative() { "-nan" } else { "nan" }.to_owned();
    }
    let sign = if d.is_sign_negative() { "-" } else { "" };
    if d.is_infinite() {
        return format!("{sign}inf");
    }
    let bits = d.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & ((1 << 52) - 1);
    if exp == 0 && frac == 0 {
        return format!("{sign}0x0p+0");
    }
    let (lead, e) = if exp == 0 {
        (0, -1022)
    } else {
        (1, exp - 1023)
    };
    let digits = format!("{frac:013x}");
    let digits = digits.trim_end_matches('0');
    let point = if digits.is_empty() { "" } else { "." };
    format!("{sign}0x{lead}{point}{digits}p{e:+}")
}

fn rust_line(input: &[u8]) -> String {
    let bool_code = |b: Option<bool>| b.map_or(-1, i32::from);
    let double = match parse::double(input) {
        Ok(d) => format!("1 0 {}", hex(d)),
        Err(Error::Invalid) => "0 22 0x0p+0".to_owned(),
        Err(Error::OutOfRange) => "0 34 0x0p+0".to_owned(),
    };
    [
        show(parse::signed(input, i64::MAX)),
        show(parse::signed(input, 1000)),
        show(parse::unsigned(input, u64::MAX)),
        show(parse::unsigned(input, 5000)),
        show(parse::int(input)),
        show(parse::int64(input)),
        show(parse::uint(input)),
        show(parse::ulong(input)),
        show(parse::ssize(input)),
        show(parse::size(input)),
        double,
        format!(
            "{} {}",
            bool_code(parse::maybe_bool_text(Some(input))),
            bool_code(parse::maybe_bool(Some(input)))
        ),
    ]
    .join(" ")
}

const EDGE_CASES: &[&str] = &[
    "",
    " ",
    "0",
    "-0",
    "+0",
    "00",
    "08",
    "0x",
    "0X",
    "0x0",
    "0xg",
    "0x1f",
    "0XFF",
    "077",
    "  42",
    "\t-7",
    "\x0b9",
    "\x0c9",
    "\r9",
    "42 ",
    "42\t",
    "1k",
    "1K",
    "1m",
    "1M",
    "1g",
    "1G",
    "1kb",
    "1t",
    "k",
    "-k",
    "1.5",
    "1e3",
    "1_000",
    "+",
    "-",
    "+-1",
    "--1",
    "5-",
    "-5",
    "2147483647",
    "2147483648",
    "-2147483648",
    "-2147483649",
    "2097151k",
    "2097152k",
    "-2097152k",
    "-2097153k",
    "1023",
    "1024",
    "1000",
    "1001",
    "-1000",
    "-1001",
    "-1",
    "4294967295",
    "4294967296",
    "4194303k",
    "4194304k",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775808",
    "-9223372036854775809",
    "8589934591g",
    "8589934592g",
    "-8589934592g",
    "-8589934593g",
    "18446744073709551615",
    "18446744073709551616",
    "17179869183g",
    "17179869184g",
    "99999999999999999999",
    "99999999999999999999xyz",
    "0x7fffffffffffffff",
    "0x8000000000000000",
    "0xffffffffffffffff",
    "0x10000000000000000",
    "01777777777777777777777",
    "02000000000000000000000",
    "5000",
    "5001",
    "4k",
    "5k",
    "true",
    "TRUE",
    "yes",
    "Yes",
    "on",
    "ON",
    "false",
    "no",
    "off",
    "Off",
    "tru",
    "yess",
    "2",
    "0x2",
    "-3",
    "maybe",
    "1.0",
    ".5",
    "5.",
    ".",
    "1e",
    "1e+",
    "1e-",
    "1E5",
    "1e5k",
    "+.5e-2x",
    "0x1p3",
    "0x1P+3",
    "0x1p",
    "0x.8",
    "0x.",
    "0xp1",
    "0x1.p1",
    "0x1.8p-1",
    "inf",
    "INF",
    "-inf",
    "infinity",
    "Infinity",
    "infinit",
    "infk",
    "nan",
    "NaN",
    "-nan",
    "nan(abc_1)",
    "nan(",
    "nan(x",
    "nanq",
    "nan()k",
    "1e308",
    "1.8e308",
    "1e308k",
    "1.7976931348623157e308",
    "1.7976931348623158e308",
    "1.7976931348623159e308",
    "2.2250738585072014e-308",
    "2.2250738585072011e-308",
    "2.2250738585072013e-308",
    "5e-324",
    "3e-324",
    "2e-324",
    "1e-400",
    "0e-999",
    "0x0p-9999",
    "0x1p-1070",
    "0x1.8p-1070",
    "0x1p-1074",
    "0x1p-1075",
    "0x1.0000000000001p-1075",
    "0x3p-1076",
    "0x1.fffffffffffffp-1023",
    "0x1.fffffffffffff8p-1023",
    "0x0.8p-1021",
    "0x1p1023",
    "0x1p1024",
    "0x1.fffffffffffffp1023",
    "0x1.fffffffffffff8p1023",
    "0x1.fffffffffffff7ffp1023",
    "0x1.00000000000008p0",
    "0x1.00000000000018p0",
    "0x1.000000000000080000001p0",
    "0x123456789abcdef0123p-20",
    "0x0000000000000000001p0",
    "1e99999999999999999999",
    "0x1p99999999999999999999",
    "0x1p-99999999999999999999",
];

const TOKENS: &[&str] = &[
    "0",
    "1",
    "7",
    "9",
    "00",
    "0x",
    "0X",
    "x",
    ".",
    "e",
    "E",
    "p",
    "P",
    "+",
    "-",
    " ",
    "\t",
    "k",
    "K",
    "m",
    "g",
    "G",
    "a",
    "f",
    "F",
    "inf",
    "INF",
    "infinity",
    "nan",
    "(",
    ")",
    "_",
    "1234567",
    "2147483647",
    "4294967296",
    "9223372036854775807",
    "9223372036854775808",
    "18446744073709551615",
    "fff",
    "1e308",
    "1e-320",
    "yes",
    "no",
    "On",
    "off",
    "true",
    "FALSE",
];

fn random_inputs(rng: &mut Rng) -> Vec<Vec<u8>> {
    let tokens: Vec<Vec<u8>> = (0..20_000)
        .map(|_| {
            (0..1 + rng.below(5))
                .flat_map(|_| TOKENS[rng.below(TOKENS.len())].bytes())
                .collect()
        })
        .collect();
    let hex_floats: Vec<Vec<u8>> = (0..20_000)
        .map(|_| {
            let digit = |rng: &mut Rng| b"0123456789abcdef"[rng.below(16)] as char;
            let int: String = (0..rng.below(4)).map(|_| digit(rng)).collect();
            let frac: String = (0..1 + rng.below(20)).map(|_| digit(rng)).collect();
            let exp = [-1080, -1022, 1020][rng.below(3)] + rng.below(60) as i64 - 30;
            format!("0x{int}.{frac}p{exp}").into_bytes()
        })
        .collect();
    let decimals: Vec<Vec<u8>> = (0..5_000)
        .map(|_| {
            let digits: String = (0..1 + rng.below(20))
                .map(|_| (b'0' + rng.below(10) as u8) as char)
                .collect();
            let exp = [-330, -308, 308][rng.below(3)] + rng.below(30) as i64 - 15;
            format!("{digits}e{exp}").into_bytes()
        })
        .collect();
    [tokens, hex_floats, decimals].concat()
}

#[test]
fn matches_git() {
    let mut inputs: Vec<Vec<u8>> = EDGE_CASES.iter().map(|s| s.as_bytes().to_vec()).collect();
    inputs.extend(random_inputs(&mut Rng::new(0x5851_f42d_4c95_7f2d)));
    let c = c_results(&inputs);
    let mismatches: Vec<String> = inputs
        .iter()
        .zip(&c)
        .filter_map(|(input, c_line)| {
            let rust = rust_line(input);
            (rust != c_line.trim_end()).then(|| {
                format!(
                    "{:?}\n    C:    {c_line}\n    Rust: {rust}",
                    String::from_utf8_lossy(input)
                )
            })
        })
        .collect();
    assert!(
        mismatches.is_empty(),
        "{} of {} inputs differ:\n{}",
        mismatches.len(),
        inputs.len(),
        mismatches[..mismatches.len().min(20)].join("\n")
    );
    eprintln!("parse: {} inputs match git", inputs.len());
}

/// Documented on `parse::double`: glibc rejects this decimal, whose 53-bit
/// rounding with an unbounded exponent stays just below 2^-1022.
#[test]
fn decimal_just_below_normal_range_is_accepted() {
    assert_eq!(
        parse::double(b"2.2250738585072012e-308"),
        Ok(f64::MIN_POSITIVE)
    );
}

#[test]
fn a_nul_ends_the_value() {
    assert_eq!(parse::int(b"12\0k"), Ok(12));
    assert_eq!(parse::maybe_bool(Some(b"yes\0no")), Some(true));
}

#[test]
fn a_missing_value_is_true() {
    assert_eq!(parse::maybe_bool_text(None), Some(true));
    assert_eq!(parse::maybe_bool(None), Some(true));
}

#[test]
#[should_panic(expected = "max must be a positive integer")]
fn negative_max_panics() {
    let _ = parse::signed(b"1", -1);
}

#[test]
fn environment_variables() {
    // SAFETY: these variables are only used by this test.
    unsafe {
        std::env::set_var("INKWELL_TEST_PARSE_YES", "Yes");
        std::env::set_var("INKWELL_TEST_PARSE_BOGUS", "bogus");
        std::env::set_var("INKWELL_TEST_PARSE_SIZE", "10k");
        std::env::remove_var("INKWELL_TEST_PARSE_UNSET");
    }
    assert_eq!(parse::env_bool("INKWELL_TEST_PARSE_UNSET", true), Ok(true));
    assert_eq!(parse::env_bool("INKWELL_TEST_PARSE_YES", false), Ok(true));
    let err = parse::env_bool("INKWELL_TEST_PARSE_BOGUS", false).unwrap_err();
    assert_eq!(
        err.to_string(),
        "bad boolean environment value 'bogus' for 'INKWELL_TEST_PARSE_BOGUS'"
    );

    assert_eq!(parse::env_ulong("INKWELL_TEST_PARSE_UNSET", 7), Ok(7));
    assert_eq!(parse::env_ulong("INKWELL_TEST_PARSE_SIZE", 7), Ok(10240));
    let err = parse::env_ulong("INKWELL_TEST_PARSE_BOGUS", 7).unwrap_err();
    assert_eq!(
        err,
        EnvError::Ulong {
            key: "INKWELL_TEST_PARSE_BOGUS".to_owned()
        }
    );
    assert_eq!(err.to_string(), "failed to parse INKWELL_TEST_PARSE_BOGUS");
}
