# Git `ctype` and the Rust standard library

Git's `ctype.c` and `sane-ctype.h` give locale-independent ASCII classification
through a 256-byte table, `sane_ctype`, and macros that test its bits. Nothing
in git reads `sane_ctype` except through those macros. Most of them match a
`u8` method in the Rust standard library for every byte, so `rust/inkwell`
does not keep the table and does not wrap those methods. Callers use the `u8`
methods directly.

`rust/inkwell/tests/ctype.rs` checks every row below against the real C macros
for all 256 bytes.

## Standard library equivalents

| Git | Rust |
|---|---|
| `isascii` | `u8::is_ascii` |
| `isdigit` | `u8::is_ascii_digit` |
| `isalpha` | `u8::is_ascii_alphabetic` |
| `isalnum` | `u8::is_ascii_alphanumeric` |
| `islower` | `u8::is_ascii_lowercase` |
| `isupper` | `u8::is_ascii_uppercase` |
| `iscntrl` | `u8::is_ascii_control` |
| `ispunct` | `u8::is_ascii_punctuation` |
| `isxdigit` | `u8::is_ascii_hexdigit` |
| `tolower` | `u8::to_ascii_lowercase` |
| `toupper` | `u8::to_ascii_uppercase` |

## Git-specific classes

These are kept in `inkwell::ctype`.

| Git | Rust | Why it is not std |
|---|---|---|
| `isspace` | `is_space` | Space, `\t`, `\n`, `\r` only. `u8::is_ascii_whitespace` also accepts form feed (`0x0c`). |
| `isprint` | `is_print` | `0x20..=0x7e`. std has only `is_ascii_graphic`, which leaves out space. |
| `is_glob_special` | `is_glob_special` | `*`, `?`, `[`, `\`. |
| `is_regex_special` | `is_regex_special` | The glob specials plus `$`, `(`, `)`, `+`, `.`, `^`, `{`, `\|`. |
| `is_pathspec_magic` | `is_pathspec_magic` | Punctuation that is neither regex special nor `]` or `}`. |
