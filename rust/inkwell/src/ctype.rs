//! Locale-independent ASCII character classification from `git/ctype.c` and
//! `git/sane-ctype.h`.
//!
//! Only the classes with no standard-library equivalent are here. For the
//! rest (`isdigit`, `isalpha`, `tolower`, ...) use the `u8::is_ascii_*` and
//! `u8::to_ascii_*` methods; `plan/ctype.md` lists the correspondence.

/// `isspace`: space, `\t`, `\n`, `\r`.
///
/// Not `u8::is_ascii_whitespace`, which also accepts form feed (`0x0c`).
pub fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

/// `isprint`: space and the graphic characters, `0x20..=0x7e`.
pub fn is_print(c: u8) -> bool {
    (0x20..=0x7e).contains(&c)
}

/// `is_glob_special`: `*`, `?`, `[`, `\`.
pub fn is_glob_special(c: u8) -> bool {
    matches!(c, b'*' | b'?' | b'[' | b'\\')
}

/// `is_regex_special`: the glob specials plus `$`, `(`, `)`, `+`, `.`, `^`,
/// `{`, `|`.
pub fn is_regex_special(c: u8) -> bool {
    is_glob_special(c) || matches!(c, b'$' | b'(' | b')' | b'+' | b'.' | b'^' | b'{' | b'|')
}

/// `is_pathspec_magic`: punctuation that is neither regex special nor `]` or
/// `}`.
pub fn is_pathspec_magic(c: u8) -> bool {
    c.is_ascii_punctuation() && !is_regex_special(c) && !matches!(c, b']' | b'}')
}
