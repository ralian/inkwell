//! Which names a ref may have, from git's `refs.c`.

use crate::lockfile::LOCK_SUFFIX;

/// What [`check_refname_format`] accepts besides ordinary full names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NameRules {
    /// `REFNAME_ALLOW_ONELEVEL`: names without a `/`, such as `HEAD`.
    pub allow_one_level: bool,
    /// `REFNAME_REFSPEC_PATTERN`: one `*` anywhere in the name.
    pub refspec_pattern: bool,
}

/// `check_refname_format`: whether `name` is a well-formed ref name.
///
/// * `name`: the full name.
/// * `rules`: what else to accept.
///
/// `None` if it is not. A well-formed name is not always one that a
/// [`RefStore`](super::RefStore) accepts; see [`check_store_name`].
pub fn check_refname_format(name: &[u8], rules: NameRules) -> Option<()> {
    let components = || name.split(|&byte| byte == b'/');
    let valid = name != b"@"
        && !name.ends_with(b".")
        && !name.iter().any(|&byte| is_forbidden(byte))
        && !name.windows(2).any(|pair| matches!(pair, b".." | b"@{"))
        && name.iter().filter(|&&byte| byte == b'*').count() <= usize::from(rules.refspec_pattern)
        && (rules.allow_one_level || name.contains(&b'/'))
        && components().all(|component| {
            !component.is_empty()
                && !component.starts_with(b".")
                && !component.ends_with(LOCK_SUFFIX.as_bytes())
        });
    valid.then_some(())
}

fn is_forbidden(byte: u8) -> bool {
    byte.is_ascii_control() || b" :?[\\^~".contains(&byte)
}

/// `refname_is_safe`: whether `name` stays below `refs/`, or is a name in
/// capitals at the top. Such a ref can be deleted even if its name is not
/// well-formed.
///
/// * `name`: the full name.
pub fn refname_is_safe(name: &[u8]) -> Option<()> {
    let safe = match name.strip_prefix(b"refs/") {
        Some(rest) => {
            !name.contains(&0)
                && !(cfg!(windows) && name.iter().any(|byte| b"\\:".contains(byte)))
                && rest
                    .split(|&byte| byte == b'/')
                    .all(|component| !matches!(component, b"" | b"." | b".."))
        }
        None => {
            !name.is_empty()
                && name
                    .iter()
                    .all(|&byte| byte.is_ascii_uppercase() || byte == b'_')
        }
    };
    safe.then_some(())
}

/// `is_root_ref_syntax`: whether `name` looks like `HEAD`: capitals, `-` and
/// `_` only.
///
/// * `name`: the full name.
pub fn is_root_ref_syntax(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|&byte| byte.is_ascii_uppercase() || matches!(byte, b'-' | b'_'))
}

/// `is_pseudo_ref`: whether `name` is a file that only looks like a ref.
/// It can be read but not updated.
///
/// * `name`: the full name.
pub fn is_pseudo_ref(name: &[u8]) -> bool {
    matches!(name, b"FETCH_HEAD" | b"MERGE_HEAD")
}

/// Whether a store may read or write the ref `name`: it is well-formed, and
/// below `refs/` or in capitals.
///
/// * `name`: the full name.
///
/// Git accepts any well-formed name, so `git update-ref config` works on the
/// file `.git/config`.
pub fn check_store_name(name: &[u8]) -> Option<()> {
    let rules = NameRules {
        allow_one_level: true,
        ..NameRules::default()
    };
    check_refname_format(name, rules)?;
    (name.starts_with(b"refs/") || is_root_ref_syntax(name)).then_some(())
}

/// The names of the directories above `name`: `refs` and `refs/heads` for
/// `refs/heads/main`.
pub(super) fn parents(name: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
    let slashes = name.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
    slashes.map(|(end, _)| &name[..end])
}
