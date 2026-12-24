# Git `parse`

Git's `parse.c` and `parse.h` read numbers and booleans from config values
and environment variables: an integer or `double` with an optional `k`,
`m` or `g` unit, and `true`/`yes`/`on`/`false`/`no`/`off`. Numbers are read
with C's `strtoimax`, `strtoumax` and `strtod`, base 0. `inkwell::parse`
reads them the same way without the C library: leading whitespace, a sign,
`0x` hexadecimal, `0` octal, and for `double` also fractions, exponents,
hexadecimal floats, `inf` and `nan`.

`rust/inkwell/tests/parse.rs` builds a C program from `parse.c` and runs
every parser on each of 45 169 inputs: hand-picked edge cases (type
limits with and without units, prefixes, whitespace, signs, the edges of
the `double` range), random strings built from number fragments, and
random hexadecimal and decimal floats near the overflow and subnormal
limits. Each result, error and value must match.

## API

Parsers take bytes and return `Result<T, parse::Error>`. Git's functions
return 0 or 1 and leave the reason in `errno`.

| Git | Rust |
|---|---|
| `git_parse_signed(value, &ret, max)` | `parse::signed(value, max)` |
| `git_parse_unsigned(value, &ret, max)` | `parse::unsigned(value, max)` |
| `git_parse_int` | `parse::int` (`i32`) |
| `git_parse_int64` | `parse::int64` (`i64`) |
| `git_parse_uint` | `parse::uint` (`u32`) |
| `git_parse_ulong` | `parse::ulong` (`c_ulong`) |
| `git_parse_ssize_t` | `parse::ssize` (`isize`) |
| `git_parse_size_t` | `parse::size` (`usize`) |
| `git_parse_double` | `parse::double` (`f64`) |
| `git_parse_maybe_bool_text` | `parse::maybe_bool_text`, `Option<bool>` |
| `git_parse_maybe_bool` | `parse::maybe_bool`, `Option<bool>` |
| `git_env_bool` | `parse::env_bool`, `Result<bool, EnvError>` |
| `git_env_ulong` | `parse::env_ulong`, `Result<c_ulong, EnvError>` |
| `errno == EINVAL` | `Err(Error::Invalid)` |
| `errno == ERANGE` | `Err(Error::OutOfRange)` |
| `get_unit_factor` | private |
| `NULL` value | `None` for the boolean parsers; the number parsers take a value, and git gives `EINVAL` for `NULL` |

`Error`'s `Display` is the reason `git config` gives in "bad numeric config
value": `invalid unit` or `out of range`. `EnvError`'s `Display` is the
message `git_env_bool` or `git_env_ulong` dies with.

`parse.rs` also has `unquote_c_style` from `quote.c`, private to the crate. It
reads quoted paths in `.gitattributes` and in `objects/info/alternates`.

## Kept from git

- A unit must be the whole rest of the value: `1k` is valid, `1kb` and
  `1k ` are not.
- Overflow is reported before a bad unit: `99999999999999999999xyz` is out
  of range, not invalid.
- `parse::unsigned` rejects a `-` anywhere in the value, even after the
  number (`5-`).
- **`parse::size` accepts at most `isize::MAX`**, because git limits
  `git_parse_size_t` to `maximum_signed_value_of_type(size_t)`.
- `parse::signed` with a negative `max` panics, where git calls `BUG`.
- A value ends at its first NUL byte, as a C string does.
- For `double`, the unit is applied after rounding, so `1e308k` is
  infinite and not an error.

## Where Rust differs from git

- **Git dies; Rust returns an error.** `env_bool` and `env_ulong` return
  `EnvError` with git's message.
- **Environment values** are read as bytes with `OsStr::as_encoded_bytes`,
  so a value that is not UTF-8 is parsed as git would; only the
  `EnvError::Bool` message replaces invalid UTF-8.
- **Two kinds of decimal `double`** get a different result from glibc's
  `strtod`. Both need 17 or more significant digits, and none of the
  compared inputs hits them:
  - a decimal that is exactly a subnormal value (it takes hundreds of
    digits) is out of range here, and glibc accepts it;
  - a decimal within about 10^-324 below 2^-1022, close enough to round up
    to it, is accepted here, and glibc rejects it
    (`2.2250738585072012e-308`).

  To get these right, the decimal would have to be compared exactly with a
  binary boundary using big integers. Hexadecimal floats are rounded here
  bit by bit and always match.

## How `double` decides a result is out of range

glibc reports `ERANGE` when the result overflows to infinity, or when it is
*tiny* and inexact. Tiny means the value, rounded to 53 bits with no limit
on the exponent, is below 2^-1022 (IEEE "tininess after rounding"). So
`0x1p-1070` is fine (exact), `5e-324` is out of range (inexact), and
`0x1.fffffffffffffp-1023` is out of range even though it rounds up to
2^-1022.
