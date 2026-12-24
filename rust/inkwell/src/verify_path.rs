//! Which paths may enter the index: `verify_path` from git's
//! `read-cache.c`, with `is_ntfs_dotgit` and `is_ntfs_dotgitmodules` from
//! `path.c` and `is_hfs_dotgit` and `is_hfs_dotgitmodules` from `utf8.c`.
//!
//! A path that a file system would resolve to `.git` could overwrite the
//! repository's own files on checkout, so every spelling that NTFS or HFS+
//! treats as `.git` is refused when that protection is on.

use crate::statinfo::{S_IFDIR, S_IFLNK, S_IFMT};

/// `core.protectHFS`, `core.protectNTFS` and `index.maxPathLen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathProtection {
    /// Refuse what HFS+ reads as `.git`. On by default on macOS.
    pub hfs: bool,
    /// Refuse what NTFS reads as `.git`. On by default everywhere.
    pub ntfs: bool,
    /// Longest path accepted, in bytes.
    pub max_len: usize,
}

impl Default for PathProtection {
    fn default() -> Self {
        Self {
            hfs: cfg!(target_os = "macos"),
            ntfs: true,
            max_len: i32::MAX as usize / 2 - 1024,
        }
    }
}

/// `enum verify_path_result`, without `PATH_INVALID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathForm {
    /// `PATH_OK`.
    Plain,
    /// `PATH_DIR_WITH_SEP`: a directory with a trailing `/`, valid only for
    /// a sparse directory entry.
    DirectoryWithSeparator,
}

/// `verify_path_internal`: check a path for the index.
///
/// * `path`: relative to the top of the work tree, `/`-separated.
/// * `mode`: the entry's mode; symbolic links may not be `.gitmodules`.
/// * `protect`: the repository's settings.
///
/// `None` is `PATH_INVALID`: an empty component, `.`, `..`, `.git` in any
/// case, or a spelling that `protect` refuses. Git's `verify_path` accepts
/// only [`PathForm::Plain`].
pub fn verify_path(path: &[u8], mode: u32, protect: &PathProtection) -> Option<PathForm> {
    let has_drive = cfg!(windows) && path.get(1) == Some(&b':');
    if path.contains(&0) || path.len() > protect.max_len || has_drive {
        return None;
    }
    let is_link = mode & S_IFMT == S_IFLNK;
    let is_dir = mode & S_IFMT == S_IFDIR;
    let mut rest = path;
    let mut at_component = true;
    loop {
        let hfs = protect.hfs && at_component;
        if hfs && (is_hfs_dot(rest, "git") || is_link && is_hfs_dot(rest, "gitmodules"))
            || protect.ntfs && (is_ntfs_dotgit(rest) || is_link && is_ntfs_dotgitmodules(rest))
        {
            return None;
        }
        if at_component {
            match rest.split_first() {
                None => return is_dir.then_some(PathForm::DirectoryWithSeparator),
                Some((&c, _)) if is_dir_sep(c) => return None,
                Some((b'.', tail)) if is_forbidden_dotfile(tail, is_link) => return None,
                Some(_) => {}
            }
        }
        // Like git, let a backslash that starts a component pass.
        let checked = usize::from(at_component);
        let Some(i) = rest
            .iter()
            .skip(checked)
            .position(|&c| is_dir_sep(c) || c == b'\\' && protect.ntfs)
            .map(|i| i + checked)
        else {
            return Some(PathForm::Plain);
        };
        if cfg!(windows) && protect.ntfs && rest[i] == b'\\' {
            return None;
        }
        at_component = is_dir_sep(rest[i]);
        rest = &rest[i + 1..];
    }
}

/// `is_dir_sep`.
pub(crate) fn is_dir_sep(c: u8) -> bool {
    c == b'/' || cfg!(windows) && c == b'\\'
}

fn ends_component(rest: &[u8]) -> bool {
    rest.first().is_none_or(|&c| is_dir_sep(c))
}

/// The opposite of `verify_dotfile`: whether `rest`, which follows a `.`,
/// completes `.`, `..`, `.git` or, for a symbolic link, `.gitmodules`.
fn is_forbidden_dotfile(rest: &[u8], is_link: bool) -> bool {
    if ends_component(rest) || rest[0] == b'.' && ends_component(&rest[1..]) {
        return true;
    }
    strip_prefix_ignore_case(rest, b"git").is_some_and(|tail| {
        ends_component(tail)
            || is_link && strip_prefix_ignore_case(tail, b"modules").is_some_and(ends_component)
    })
}

fn strip_prefix_ignore_case<'a>(s: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    let (head, tail) = s.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

/// `is_ntfs_dotgit`: whether NTFS opens `.git` for the first component of
/// `name`: `.git` or its short name `git~1`, then any dots and spaces, or
/// an alternate data stream.
///
/// * `name`: a path; `/` and `\` both end the component.
pub fn is_ntfs_dotgit(name: &[u8]) -> bool {
    strip_prefix_ignore_case(name, b".git")
        .or_else(|| strip_prefix_ignore_case(name, b"git~1"))
        .is_some_and(|tail| {
            tail.iter()
                .find(|&&c| c != b'.' && c != b' ')
                .is_none_or(|c| matches!(c, b'/' | b'\\' | b':'))
        })
}

/// `is_ntfs_dotgitmodules`: whether NTFS opens `.gitmodules` for `name`,
/// including its short names `gitmod~1` to `~4` and `gi7eba~1` and on.
///
/// * `name`: the last component of a path.
pub fn is_ntfs_dotgitmodules(name: &[u8]) -> bool {
    const NAME: &[u8] = b"gitmodules";
    const SHORT_PREFIX: &[u8] = b"gi7eba";
    let only_dots_and_spaces = |tail: &[u8]| {
        tail.iter()
            .find(|&&c| c != b'.' && c != b' ')
            .is_none_or(|&c| c == b':')
    };
    if let Some(tail) = name
        .strip_prefix(b".")
        .and_then(|rest| strip_prefix_ignore_case(rest, NAME))
    {
        return only_dots_and_spaces(tail);
    }
    let Some((short, tail)) = name.split_at_checked(8) else {
        return false;
    };
    let regular = strip_prefix_ignore_case(short, &NAME[..6])
        .is_some_and(|n| n[0] == b'~' && (b'1'..=b'4').contains(&n[1]));
    let fallback = short.iter().position(|&c| c == b'~').is_some_and(|tilde| {
        tilde <= 6
            && short[..tilde].eq_ignore_ascii_case(&SHORT_PREFIX[..tilde])
            && (b'1'..=b'9').contains(&short[tilde + 1])
            && short[tilde + 2..].iter().all(u8::is_ascii_digit)
    });
    (regular || fallback) && only_dots_and_spaces(tail)
}

/// `is_hfs_dot_str`: whether HFS+ opens `.` + `needle` for the first
/// component of `path`. HFS+ ignores case and some invisible characters.
///
/// * `path`: a path; invalid UTF-8 never matches.
/// * `needle`: the lowercase ASCII name after the dot, such as `git`.
pub fn is_hfs_dot(path: &[u8], needle: &str) -> bool {
    let mut rest = path;
    let matches = std::iter::once('.')
        .chain(needle.chars())
        .all(|want| next_hfs_char(&mut rest).is_some_and(|c| c.to_ascii_lowercase() == want));
    matches && next_hfs_char(&mut rest).is_none_or(|c| u8::try_from(c).is_ok_and(is_dir_sep))
}

/// `next_hfs_char`: the next character HFS+ does not ignore, or `None` at
/// the end of `rest` or at invalid UTF-8.
fn next_hfs_char(rest: &mut &[u8]) -> Option<char> {
    loop {
        let c = pick_one_utf8_char(rest)?;
        *rest = &rest[c.len_utf8()..];
        if !matches!(
            c,
            '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'
        ) {
            return Some(c);
        }
    }
}

/// `pick_one_utf8_char`, which also rejects U+FFFE and U+FFFF.
fn pick_one_utf8_char(s: &[u8]) -> Option<char> {
    let len = match s.first()? {
        0x00..=0x7f => 1,
        0x80..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xff => 4,
    };
    std::str::from_utf8(s.get(..len)?)
        .ok()?
        .chars()
        .next()
        .filter(|c| !matches!(c, '\u{fffe}' | '\u{ffff}'))
}
