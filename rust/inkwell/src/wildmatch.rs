//! Shell-style pattern matching from `git/wildmatch.c`.
//!
//! `?`, `*`, `**`, `[...]` and `\` follow git's wildmatch rules.
//! `plan/wildmatch.md` maps the C API to this module.

use crate::ctype::{is_glob_special, is_print, is_space};

/// Case-insensitive match (`WM_CASEFOLD`).
pub const CASEFOLD: u32 = 1;

/// `*` and `?` do not match `/`; a `**` component can (`WM_PATHNAME`).
pub const PATHNAME: u32 = 2;

const MATCH: i32 = 0;
const NOMATCH: i32 = 1;
const ABORT_ALL: i32 = -1;
const ABORT_TO_STARSTAR: i32 = -2;

/// Match `text` against the shell-style `pattern` (`wildmatch`).
///
/// `flags` is zero or a combination of [`CASEFOLD`] and [`PATHNAME`].
/// Returns `Some(())` when `pattern` matches the whole of `text`.
pub fn wildmatch(pattern: &[u8], text: &[u8], flags: u32) -> Option<()> {
    (dowild(pattern, text, flags) == MATCH).then_some(())
}

fn at(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

fn rest(s: &[u8], i: usize) -> &[u8] {
    s.get(i..).unwrap_or(&[])
}

fn fold(c: u8, flags: u32) -> u8 {
    if flags & CASEFOLD != 0 && c.is_ascii_uppercase() {
        c.to_ascii_lowercase()
    } else {
        c
    }
}

fn is_blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn is_graph(c: u8) -> bool {
    (0x21..=0x7e).contains(&c)
}

fn dowild(pattern: &[u8], text: &[u8], flags: u32) -> i32 {
    let mut pi = 0;
    let mut ti = 0;

    while at(pattern, pi) != 0 {
        let mut p_ch = at(pattern, pi);
        let mut t_ch = at(text, ti);
        if t_ch == 0 && p_ch != b'*' {
            return ABORT_ALL;
        }
        t_ch = fold(t_ch, flags);
        p_ch = fold(p_ch, flags);

        match p_ch {
            b'\\' => {
                pi += 1;
                if t_ch != at(pattern, pi) {
                    return NOMATCH;
                }
            }
            b'?' => {
                if flags & PATHNAME != 0 && t_ch == b'/' {
                    return NOMATCH;
                }
            }
            b'*' => match star(pattern, text, flags, &mut pi, &mut ti, t_ch) {
                Star::Return(code) => return code,
                Star::Continue => {}
            },
            b'[' => match class(pattern, flags, &mut pi, t_ch) {
                Ok(accepted) => {
                    if !accepted || (flags & PATHNAME != 0 && t_ch == b'/') {
                        return NOMATCH;
                    }
                }
                Err(code) => return code,
            },
            _ => {
                if t_ch != p_ch {
                    return NOMATCH;
                }
            }
        }

        pi += 1;
        ti += 1;
    }

    if at(text, ti) != 0 { NOMATCH } else { MATCH }
}

enum Star {
    Return(i32),
    Continue,
}

fn star(
    pattern: &[u8],
    text: &[u8],
    flags: u32,
    pi: &mut usize,
    ti: &mut usize,
    mut t_ch: u8,
) -> Star {
    *pi += 1;
    let match_slash = if at(pattern, *pi) == b'*' {
        let prev_p = *pi;
        *pi += 1;
        while at(pattern, *pi) == b'*' {
            *pi += 1;
        }
        if flags & PATHNAME == 0 {
            true
        } else if (prev_p < 2 || at(pattern, prev_p - 2) == b'/')
            && (at(pattern, *pi) == 0
                || at(pattern, *pi) == b'/'
                || (at(pattern, *pi) == b'\\' && at(pattern, *pi + 1) == b'/'))
        {
            if at(pattern, *pi) == b'/'
                && dowild(rest(pattern, *pi + 1), rest(text, *ti), flags) == MATCH
            {
                return Star::Return(MATCH);
            }
            true
        } else {
            false
        }
    } else {
        flags & PATHNAME == 0
    };

    if at(pattern, *pi) == 0 {
        if !match_slash && rest(text, *ti).contains(&b'/') {
            return Star::Return(ABORT_TO_STARSTAR);
        }
        return Star::Return(MATCH);
    }
    if !match_slash && at(pattern, *pi) == b'/' {
        let Some(slash) = rest(text, *ti).iter().position(|&c| c == b'/') else {
            return Star::Return(ABORT_ALL);
        };
        *ti += slash;
        return Star::Continue;
    }

    loop {
        if t_ch == 0 {
            break;
        }
        if !is_glob_special(at(pattern, *pi)) {
            let p_ch = fold(at(pattern, *pi), flags);
            while at(text, *ti) != 0 && (match_slash || at(text, *ti) != b'/') {
                t_ch = fold(at(text, *ti), flags);
                if t_ch == p_ch {
                    break;
                }
                *ti += 1;
            }
            t_ch = fold(at(text, *ti), flags);
            if t_ch != p_ch {
                return Star::Return(if match_slash {
                    ABORT_ALL
                } else {
                    ABORT_TO_STARSTAR
                });
            }
        }
        let matched = dowild(rest(pattern, *pi), rest(text, *ti), flags);
        if matched != NOMATCH && (!match_slash || matched != ABORT_TO_STARSTAR) {
            return Star::Return(matched);
        }
        if !match_slash && t_ch == b'/' {
            return Star::Return(ABORT_TO_STARSTAR);
        }
        *ti += 1;
        t_ch = at(text, *ti);
    }
    Star::Return(ABORT_ALL)
}

fn class(pattern: &[u8], flags: u32, pi: &mut usize, t_ch: u8) -> Result<bool, i32> {
    *pi += 1;
    let mut p_ch = at(pattern, *pi);
    if p_ch == b'^' {
        p_ch = b'!';
    }
    let negated = p_ch == b'!';
    if negated {
        *pi += 1;
        p_ch = at(pattern, *pi);
    }

    let mut prev_ch = 0;
    let mut matched = false;
    loop {
        if p_ch == 0 {
            return Err(ABORT_ALL);
        }
        if p_ch == b'\\' {
            *pi += 1;
            p_ch = at(pattern, *pi);
            if p_ch == 0 {
                return Err(ABORT_ALL);
            }
            if t_ch == p_ch {
                matched = true;
            }
        } else if p_ch == b'-'
            && prev_ch != 0
            && at(pattern, *pi + 1) != 0
            && at(pattern, *pi + 1) != b']'
        {
            *pi += 1;
            p_ch = at(pattern, *pi);
            if p_ch == b'\\' {
                *pi += 1;
                p_ch = at(pattern, *pi);
                if p_ch == 0 {
                    return Err(ABORT_ALL);
                }
            }
            if t_ch <= p_ch && t_ch >= prev_ch {
                matched = true;
            } else if flags & CASEFOLD != 0 && t_ch.is_ascii_lowercase() {
                let upper = t_ch.to_ascii_uppercase();
                if upper <= p_ch && upper >= prev_ch {
                    matched = true;
                }
            }
            p_ch = 0;
        } else if p_ch == b'[' && at(pattern, *pi + 1) == b':' {
            let start = *pi + 2;
            let mut end = start;
            while at(pattern, end) != 0 && at(pattern, end) != b']' {
                end += 1;
            }
            if at(pattern, end) == 0 {
                return Err(ABORT_ALL);
            }
            let name_len = end.saturating_sub(start + 1);
            if end < start + 1 || at(pattern, end - 1) != b':' {
                p_ch = b'[';
                if t_ch == p_ch {
                    matched = true;
                }
            } else {
                let name = &pattern[start..start + name_len];
                match class_named(name, t_ch, flags) {
                    Some(hit) => matched |= hit,
                    None => return Err(ABORT_ALL),
                }
                *pi = end;
                p_ch = 0;
            }
        } else if t_ch == p_ch {
            matched = true;
        }

        prev_ch = p_ch;
        *pi += 1;
        p_ch = at(pattern, *pi);
        if p_ch == b']' {
            break;
        }
    }

    Ok(matched != negated)
}

fn class_named(name: &[u8], t_ch: u8, flags: u32) -> Option<bool> {
    Some(match name {
        b"alnum" => t_ch.is_ascii_alphanumeric(),
        b"alpha" => t_ch.is_ascii_alphabetic(),
        b"blank" => is_blank(t_ch),
        b"cntrl" => t_ch.is_ascii_control(),
        b"digit" => t_ch.is_ascii_digit(),
        b"graph" => is_graph(t_ch),
        b"lower" => t_ch.is_ascii_lowercase(),
        b"print" => is_print(t_ch),
        b"punct" => t_ch.is_ascii_punctuation(),
        b"space" => is_space(t_ch),
        b"upper" => {
            t_ch.is_ascii_uppercase() || (flags & CASEFOLD != 0 && t_ch.is_ascii_lowercase())
        }
        b"xdigit" => t_ch.is_ascii_hexdigit(),
        _ => return None,
    })
}
