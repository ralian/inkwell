//! Numbers and booleans in config values and environment variables, from
//! `git/parse.c` and `git/parse.h`.
//!
//! Numbers are read the way C's `strtoimax`, `strtoumax` and `strtod` read
//! them with base 0: leading whitespace, an optional sign, then decimal,
//! `0x` hexadecimal or `0` octal digits (for `double`, also decimal and
//! hexadecimal fractions and exponents, `inf` and `nan`). The number may be
//! followed by a unit, `k`, `m` or `g` in either case, which multiplies it
//! by 2^10, 2^20 or 2^30; anything else after it is an error. As in C, a
//! value ends at its first NUL byte.
//!
//! `plan/parse.md` lists the correspondence.

use std::env;
use std::ffi::c_ulong;
use std::fmt;

/// Why a value is not a number (`errno` after a failed `git_parse_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `EINVAL`: empty, not a number, or followed by something other than
    /// a unit.
    Invalid,
    /// `ERANGE`: a number outside the type's range, with its unit applied.
    /// For [`double`], also a result that overflows, or an inexact one too
    /// small to be a normal `f64`.
    OutOfRange,
}

impl fmt::Display for Error {
    /// The reasons `git config` gives in "bad numeric config value".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Invalid => "invalid unit",
            Error::OutOfRange => "out of range",
        })
    }
}

impl std::error::Error for Error {}

/// An environment variable that [`env_bool`] or [`env_ulong`] could not
/// parse. Git dies with this message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvError {
    /// The value of `key` is not a boolean.
    Bool {
        /// The variable's name.
        key: String,
        /// Its value, with invalid UTF-8 replaced.
        value: String,
    },
    /// The value of `key` is not an `unsigned long`.
    Ulong {
        /// The variable's name.
        key: String,
    },
}

impl fmt::Display for EnvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EnvError::Bool { key, value } => {
                write!(f, "bad boolean environment value '{value}' for '{key}'")
            }
            EnvError::Ulong { key } => write!(f, "failed to parse {key}"),
        }
    }
}

impl std::error::Error for EnvError {}

/// The bytes C would see: up to the first NUL.
fn c_str(value: &[u8]) -> &[u8] {
    value.split(|&b| b == 0).next().unwrap_or_default()
}

/// The number of leading bytes that satisfy `pred`.
fn span(s: &[u8], pred: impl Fn(u8) -> bool) -> usize {
    s.iter().take_while(|&&b| pred(b)).count()
}

/// C's `isspace` in the C locale.
fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Skip whitespace and a sign; returns whether the sign was `-`.
fn sign(s: &[u8]) -> (bool, &[u8]) {
    let s = &s[span(s, is_c_space)..];
    match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    }
}

/// `get_unit_factor`: what the bytes after a number multiply it by.
fn unit_factor(rest: &[u8]) -> Option<u64> {
    match rest.to_ascii_lowercase().as_slice() {
        b"" => Some(1),
        b"k" => Some(1 << 10),
        b"m" => Some(1 << 20),
        b"g" => Some(1 << 30),
        _ => None,
    }
}

/// An integer as `strtoimax` and `strtoumax` read it with base 0.
struct Integer<'a> {
    negative: bool,
    /// The digits' value, or `None` if it does not fit in a `u64`.
    magnitude: Option<u64>,
    rest: &'a [u8],
}

/// Returns `None` if no digits were read, when C sets `end` to `value`.
fn integer(s: &[u8]) -> Option<Integer<'_>> {
    let (negative, s) = sign(s);
    let hex_digits = s
        .strip_prefix(b"0x")
        .or_else(|| s.strip_prefix(b"0X"))
        .filter(|d| d.first().is_some_and(u8::is_ascii_hexdigit));
    let (radix, digits) = match hex_digits {
        Some(d) => (16, d),
        None if s.first() == Some(&b'0') => (8, s),
        None => (10, s),
    };
    let len = span(digits, |b| char::from(b).is_digit(radix));
    if len == 0 {
        return None;
    }
    let magnitude = digits[..len].iter().try_fold(0u64, |acc, &b| {
        let digit = char::from(b).to_digit(radix)?;
        acc.checked_mul(u64::from(radix))?
            .checked_add(u64::from(digit))
    });
    Some(Integer {
        negative,
        magnitude,
        rest: &digits[len..],
    })
}

/// Parse a signed integer of at most `max`, and at least `-max - 1`, with
/// an optional unit (`git_parse_signed`).
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
/// * `max`: the largest value accepted, after the unit is applied.
///
/// # Panics
///
/// If `max` is negative (git's `BUG`) and `value` is not empty.
pub fn signed(value: &[u8], max: i64) -> Result<i64, Error> {
    let value = c_str(value);
    if value.is_empty() {
        return Err(Error::Invalid);
    }
    assert!(max >= 0, "max must be a positive integer");
    let n = integer(value).ok_or(Error::Invalid)?;
    let magnitude = n.magnitude.ok_or(Error::OutOfRange)?;
    let val = if n.negative {
        0i64.checked_sub_unsigned(magnitude)
    } else {
        i64::try_from(magnitude).ok()
    }
    .ok_or(Error::OutOfRange)?;
    let factor = unit_factor(n.rest).ok_or(Error::Invalid)? as i64;
    if (val < 0 && (-max - 1) / factor > val) || (val > 0 && max / factor < val) {
        return Err(Error::OutOfRange);
    }
    Ok(val * factor)
}

/// Parse an unsigned integer of at most `max`, with an optional unit
/// (`git_parse_unsigned`). A `-` anywhere in `value` makes it invalid.
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
/// * `max`: the largest value accepted, after the unit is applied.
pub fn unsigned(value: &[u8], max: u64) -> Result<u64, Error> {
    let value = c_str(value);
    if value.is_empty() || value.contains(&b'-') {
        return Err(Error::Invalid);
    }
    let n = integer(value).ok_or(Error::Invalid)?;
    let magnitude = n.magnitude.ok_or(Error::OutOfRange)?;
    let factor = unit_factor(n.rest).ok_or(Error::Invalid)?;
    factor
        .checked_mul(magnitude)
        .filter(|&v| v <= max)
        .ok_or(Error::OutOfRange)
}

/// Parse an `int` with an optional unit (`git_parse_int`).
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn int(value: &[u8]) -> Result<i32, Error> {
    signed(value, i32::MAX.into()).map(|v| v as i32)
}

/// Parse an `int64_t` with an optional unit (`git_parse_int64`).
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn int64(value: &[u8]) -> Result<i64, Error> {
    signed(value, i64::MAX)
}

/// Parse an `unsigned int` with an optional unit (`git_parse_uint`).
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn uint(value: &[u8]) -> Result<u32, Error> {
    unsigned(value, u32::MAX.into()).map(|v| v as u32)
}

/// Parse an `unsigned long` with an optional unit (`git_parse_ulong`).
/// `unsigned long` is 64 bits on Unix and 32 on Windows.
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn ulong(value: &[u8]) -> Result<c_ulong, Error> {
    // `c_ulong` is `u64` here but `u32` on Windows, where the conversion is real.
    #[allow(clippy::useless_conversion)]
    unsigned(value, c_ulong::MAX.into()).map(|v| v as c_ulong)
}

/// Parse an `ssize_t` with an optional unit (`git_parse_ssize_t`).
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn ssize(value: &[u8]) -> Result<isize, Error> {
    signed(value, isize::MAX as i64).map(|v| v as isize)
}

/// Parse a `size_t` with an optional unit (`git_parse_size_t`).
///
/// **The largest value accepted is `isize::MAX`, not `usize::MAX`**:
/// git limits it to `maximum_signed_value_of_type(size_t)`.
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn size(value: &[u8]) -> Result<usize, Error> {
    unsigned(value, isize::MAX as u64).map(|v| v as usize)
}

/// Parse a `double` with an optional unit (`git_parse_double`).
///
/// Decimal and hexadecimal (`0x1.8p3`) numbers, `inf`, `infinity` and
/// `nan` are read as glibc's `strtod` reads them, and rounded the same
/// way. The unit is applied after rounding, so a large number with `g` can
/// become infinite without an error, as in git.
///
/// # Errors
///
/// [`Error::OutOfRange`] if the number overflows, or is below the normal
/// `f64` range and not exact. As in glibc, "below" is judged after
/// rounding to 53 bits with no limit on the exponent, so a number just
/// under 2^-1022 that rounds up to it can still be out of range.
///
/// Two kinds of decimal differ from glibc, both needing 17 or more
/// significant digits: one written out exactly to a subnormal value
/// (hundreds of digits) is out of range here, and glibc accepts it; one
/// within about 10^-324 below 2^-1022, close enough to round up to it, is
/// accepted here, and glibc rejects it. Hexadecimal numbers always match.
///
/// # Arguments
///
/// * `value`: the text, for example a config value.
pub fn double(value: &[u8]) -> Result<f64, Error> {
    let value = c_str(value);
    if value.is_empty() {
        return Err(Error::Invalid);
    }
    let (negative, s) = sign(value);
    let (magnitude, rest) = special(s)
        .map(|(v, rest)| (Ok(v), rest))
        .or_else(|| hex_float(s))
        .or_else(|| decimal_float(s))
        .ok_or(Error::Invalid)?;
    let magnitude = magnitude?;
    let factor = unit_factor(rest).ok_or(Error::Invalid)?;
    let val = if negative { -magnitude } else { magnitude };
    Ok(val * factor as f64)
}

/// `inf`, `infinity`, `nan` and `nan(chars)`, in any case.
fn special(s: &[u8]) -> Option<(f64, &[u8])> {
    let starts =
        |s: &[u8], word: &[u8]| s.len() >= word.len() && s[..word.len()].eq_ignore_ascii_case(word);
    if starts(s, b"infinity") {
        Some((f64::INFINITY, &s[8..]))
    } else if starts(s, b"inf") {
        Some((f64::INFINITY, &s[3..]))
    } else if starts(s, b"nan") {
        let rest = &s[3..];
        let chars = rest
            .strip_prefix(b"(")
            .map(|r| span(r, |b| b.is_ascii_alphanumeric() || b == b'_'));
        let rest = match chars {
            Some(n) if rest.get(1 + n) == Some(&b')') => &rest[2 + n..],
            _ => rest,
        };
        Some((f64::NAN, rest))
    } else {
        None
    }
}

/// The digits of a number in `radix`: the bytes before the point, the
/// bytes after it, and what follows. `None` if there are no digits.
fn mantissa(s: &[u8], radix: u32) -> Option<(&[u8], &[u8], &[u8])> {
    let is_digit = |b: u8| char::from(b).is_digit(radix);
    let int_len = span(s, is_digit);
    let (frac, rest) = match s[int_len..].strip_prefix(b".") {
        Some(after) => {
            let n = span(after, is_digit);
            (&after[..n], &after[n..])
        }
        None => (&s[..0], &s[int_len..]),
    };
    (int_len + frac.len() > 0).then_some((&s[..int_len], frac, rest))
}

/// An exponent after `e` or `p`: `(value, rest)`, or `(0, s)` if `s` does
/// not start with one. The value saturates far beyond any `f64`.
fn exponent(s: &[u8], marker: u8) -> (i64, &[u8]) {
    let Some(after) = s
        .first()
        .filter(|b| b.eq_ignore_ascii_case(&marker))
        .map(|_| &s[1..])
    else {
        return (0, s);
    };
    let (negative, digits) = match after.first() {
        Some(b'-') => (true, &after[1..]),
        Some(b'+') => (false, &after[1..]),
        _ => (false, after),
    };
    let n = span(digits, |b| b.is_ascii_digit());
    if n == 0 {
        return (0, s);
    }
    let value = digits[..n].iter().fold(0i64, |acc, &b| {
        (acc * 10 + i64::from(b - b'0')).min(1 << 40)
    });
    (if negative { -value } else { value }, &digits[n..])
}

fn decimal_float(s: &[u8]) -> Option<(Result<f64, Error>, &[u8])> {
    let (int, frac, after) = mantissa(s, 10)?;
    let (_, rest) = exponent(after, b'e');
    let text = std::str::from_utf8(&s[..s.len() - rest.len()]).ok()?;
    let value: f64 = text.parse().ok()?;
    let nonzero = int.iter().chain(frac).any(|&b| b != b'0');
    let tiny = value.abs() < f64::MIN_POSITIVE && nonzero;
    let result = if value.is_infinite() || tiny {
        Err(Error::OutOfRange)
    } else {
        Ok(value)
    };
    Some((result, rest))
}

fn hex_float(s: &[u8]) -> Option<(Result<f64, Error>, &[u8])> {
    let digits = s.strip_prefix(b"0x").or_else(|| s.strip_prefix(b"0X"))?;
    let (int, frac, after) = mantissa(digits, 16)?;
    let (exp, rest) = exponent(after, b'p');
    Some((round_hex(int, frac, exp), rest))
}

/// The value of hexadecimal digits `int.frac` times 2^`exp`, rounded to
/// nearest, ties to even.
fn round_hex(int: &[u8], frac: &[u8], exp: i64) -> Result<f64, Error> {
    let digits: Vec<u64> = int
        .iter()
        .chain(frac)
        .map(|&b| u64::from(char::from(b).to_digit(16).unwrap()))
        .skip_while(|&d| d == 0)
        .collect();
    if digits.is_empty() {
        return Ok(0.0);
    }
    let (head, tail) = digits.split_at(digits.len().min(16));
    let m = head.iter().fold(0u64, |acc, &d| acc << 4 | d);
    let sticky = tail.iter().any(|&d| d != 0);

    let lz = m.leading_zeros();
    let m = m << lz;
    let top = exp - 4 * frac.len() as i64 + 4 * tail.len() as i64 - i64::from(lz) + 63;
    if top > 1023 {
        return Err(Error::OutOfRange);
    }
    let tiny = top < -1022 && !rounds_up_to_normal(m, sticky, top);
    let shift = 11 + (-1022 - top).max(0);
    let (kept, up, inexact) = match shift {
        ..64 => {
            let rem = m & ((1 << shift) - 1);
            let half = 1 << (shift - 1);
            let kept = m >> shift;
            let up = rem > half || (rem == half && (sticky || kept & 1 == 1));
            (kept, up, rem != 0 || sticky)
        }
        64 => (0, m > 1 << 63 || (m == 1 << 63 && sticky), true),
        _ => (0, false, true),
    };
    let mut kept = kept + u64::from(up);
    let mut top = top.max(-1022);
    if kept == 1 << 53 {
        kept >>= 1;
        top += 1;
        if top > 1023 {
            return Err(Error::OutOfRange);
        }
    }
    let bits = if kept >= 1 << 52 {
        ((top + 1023) as u64) << 52 | (kept - (1 << 52))
    } else {
        kept
    };
    if tiny && inexact {
        return Err(Error::OutOfRange);
    }
    Ok(f64::from_bits(bits))
}

/// Whether `m` (top bit set) times 2^(`top` - 63), rounded to 53 bits with
/// no limit on the exponent, is at least 2^-1022. glibc only reports a
/// result below the normal range as too small when this is false.
fn rounds_up_to_normal(m: u64, sticky: bool, top: i64) -> bool {
    let rem = m & 0x7ff;
    let kept = m >> 11;
    let up = rem > 0x400 || (rem == 0x400 && (sticky || kept & 1 == 1));
    top == -1023 && kept + u64::from(up) == 1 << 53
}

/// Parse `true`, `yes`, `on`, `false`, `no` or `off`, in any case
/// (`git_parse_maybe_bool_text`).
///
/// A missing value (a config key with no `=`) is `true`, and an empty one
/// is `false`. Returns `None` for anything else.
///
/// # Arguments
///
/// * `value`: the text, or `None` if there is none.
pub fn maybe_bool_text(value: Option<&[u8]>) -> Option<bool> {
    let Some(value) = value else {
        return Some(true);
    };
    let value = c_str(value).to_ascii_lowercase();
    match value.as_slice() {
        b"" | b"false" | b"no" | b"off" => Some(false),
        b"true" | b"yes" | b"on" => Some(true),
        _ => None,
    }
}

/// Parse a boolean as [`maybe_bool_text`] does, or an `int`, which is
/// true if it is not zero (`git_parse_maybe_bool`, which is
/// `git_config_bool` without dying). Returns `None` for anything else.
///
/// # Arguments
///
/// * `value`: the text, or `None` if there is none.
pub fn maybe_bool(value: Option<&[u8]>) -> Option<bool> {
    maybe_bool_text(value).or_else(|| int(value?).ok().map(|v| v != 0))
}

fn env_value(key: &str) -> Option<Vec<u8>> {
    env::var_os(key).map(|v| v.as_encoded_bytes().to_vec())
}

/// Read the environment variable `key` as a boolean with
/// [`maybe_bool`], or `default` if it is not set (`git_env_bool`).
///
/// # Errors
///
/// [`EnvError::Bool`] if it is set but not a boolean; git dies.
///
/// # Arguments
///
/// * `key`: the variable's name.
/// * `default`: the value if the variable is not set.
pub fn env_bool(key: &str, default: bool) -> Result<bool, EnvError> {
    let Some(value) = env_value(key) else {
        return Ok(default);
    };
    maybe_bool(Some(&value)).ok_or_else(|| EnvError::Bool {
        key: key.to_owned(),
        value: String::from_utf8_lossy(&value).into_owned(),
    })
}

/// Read the environment variable `key` with [`ulong`], or `default` if it
/// is not set (`git_env_ulong`).
///
/// # Errors
///
/// [`EnvError::Ulong`] if it is set but not an `unsigned long`; git dies.
///
/// # Arguments
///
/// * `key`: the variable's name.
/// * `default`: the value if the variable is not set.
pub fn env_ulong(key: &str, default: c_ulong) -> Result<c_ulong, EnvError> {
    env_value(key).map_or(Ok(default), |value| {
        ulong(&value).map_err(|_| EnvError::Ulong {
            key: key.to_owned(),
        })
    })
}

/// `quote_c_style`: a path as git prints it, in quotes if it has bytes that
/// need them.
///
/// * `path`: the path.
/// * `quote_high`: whether bytes that are not ASCII need them.
pub(crate) fn quote_c_style(path: &[u8], quote_high: bool) -> Vec<u8> {
    let quoted = path.iter().flat_map(|&byte| {
        let letter = match byte {
            0x07 => b'a',
            0x08 => b'b',
            0x0c => b'f',
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            0x0b => b'v',
            b'\\' | b'"' => byte,
            0..0x20 | 0x7f => return format!("\\{byte:03o}").into_bytes(),
            0x80.. if quote_high => return format!("\\{byte:03o}").into_bytes(),
            _ => return vec![byte],
        };
        vec![b'\\', letter]
    });
    let quoted: Vec<u8> = quoted.collect();
    if quoted == path {
        return quoted;
    }
    [b"\"", &quoted[..], b"\""].concat()
}

/// `unquote_c_style`: the contents of the quoted string that `text` starts
/// with, and what comes after it. `None` if there is no such string.
pub(crate) fn unquote_c_style(text: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut rest = text.strip_prefix(b"\"")?;
    let mut out = Vec::new();
    loop {
        let (&byte, tail) = rest.split_first()?;
        rest = tail;
        if byte == b'"' {
            return Some((out, rest));
        }
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let (&escape, tail) = rest.split_first()?;
        rest = tail;
        out.push(match escape {
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            b'\\' | b'"' => escape,
            b'0'..=b'3' => {
                let (digits, tail) = rest.split_at_checked(2)?;
                rest = tail;
                digits.iter().try_fold(escape - b'0', |value, digit| {
                    matches!(digit, b'0'..=b'7').then(|| value << 3 | (digit - b'0'))
                })?
            }
            _ => return None,
        });
    }
}
