//! Creating commits, from `commit.c`, `sequencer.c` and `builtin/commit.c`.
//!
//! `plan/commit.md` lists what is missing.

mod amend;
mod message;

use std::fmt;
use std::io;
use std::path::Path;

use crate::config::{Config, ConfigError, is_missing};
use crate::hash::ObjectId;
use crate::ident::Ident;
use crate::odb::{ObjectStore, ObjectType};
use crate::refs::{Change, Expected, RefError, RefLog, RefStore, RefUpdate, RefValue};
use crate::tempfile::fs;

pub use amend::Replaced;
pub use message::{Cleanup, comment_prefix, commented, cut_line, strip_space};

/// Why a commit could not be made.
#[derive(Debug)]
pub enum CommitError {
    /// The message contains a NUL byte.
    NulInMessage,
    /// The commit could not be stored.
    Store(io::Error),
    /// The commit was stored, but `HEAD` could not be moved to it.
    Head(RefError),
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NulInMessage => f.write_str("a NUL byte in commit log message not allowed."),
            Self::Store(error) => write!(f, "failed to write commit object: {error}"),
            Self::Head(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CommitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NulInMessage => None,
            Self::Store(error) => Some(error),
            Self::Head(error) => Some(error),
        }
    }
}

/// A commit to be stored.
#[derive(Clone, Debug)]
pub struct NewCommit<'a> {
    /// The tree.
    pub tree: ObjectId,
    /// The parents, the first one first.
    pub parents: Vec<ObjectId>,
    /// Who wrote the change.
    pub author: &'a Ident,
    /// Who makes the commit.
    pub committer: &'a Ident,
    /// The encoding of `message` from [`commit_encoding`], or `None` for
    /// UTF-8.
    pub encoding: Option<&'a [u8]>,
    /// More headers, as whole lines, from [`Replaced`]. Usually empty.
    pub extra_headers: &'a [u8],
    /// The message, cleaned up.
    pub message: &'a [u8],
}

/// A commit that was stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Committed {
    /// Its ID.
    pub oid: ObjectId,
    /// Some of the text was not UTF-8 and was taken for Latin-1. Git warns
    /// about this.
    pub reencoded: bool,
}

impl NewCommit<'_> {
    /// `write_commit_tree` and `ensure_utf8`: the object's contents, and
    /// whether some of it was not UTF-8. `None` if the message has a NUL byte.
    fn contents(&self) -> Option<(Vec<u8>, bool)> {
        if self.message.contains(&0) {
            return None;
        }
        let parents = self.parents.iter().map(|oid| format!("parent {oid}\n"));
        let mut data = format!("tree {}\n{}", self.tree, parents.collect::<String>()).into_bytes();
        let encoding = self.encoding.map(|name| (&b"encoding "[..], name.to_vec()));
        let headers = [
            (&b"author "[..], self.author.line()),
            (b"committer ", self.committer.line()),
        ];
        for (key, value) in headers.into_iter().chain(encoding) {
            data.extend([key, &value, b"\n"].concat());
        }
        data.extend(self.extra_headers);
        data.push(b'\n');
        data.extend(self.message);
        match self.encoding {
            None => {
                let fixed = to_utf8(&data);
                let reencoded = fixed != data;
                Some((fixed, reencoded))
            }
            Some(_) => Some((data, false)),
        }
    }

    /// `commit_tree_extended` and `update_head_with_reflog`: store the commit,
    /// and move `HEAD`, or the branch it points to, to it.
    ///
    /// * `repo`: the repository.
    /// * `head`: the commit that `HEAD` must still have, or `None` if its
    ///   branch must not exist yet.
    /// * `action`: what the reflog says before the subject, such as `commit`.
    #[maybe_async::maybe_async]
    pub async fn write_to_head<R: ObjectStore + RefStore>(
        &self,
        repo: &R,
        head: Option<ObjectId>,
        action: &[u8],
    ) -> Result<Committed, CommitError> {
        let (data, reencoded) = self.contents().ok_or(CommitError::NulInMessage)?;
        let oid = repo.write_object(ObjectType::Commit, &data).await;
        let oid = oid.map_err(CommitError::Store)?;
        let subject = self.message.split(|&byte| byte == b'\n').next();
        let log = RefLog {
            committer: self.committer.line(),
            message: [action, b": ", subject.unwrap_or_default()].concat(),
            create: false,
        };
        let expected = head.map_or(Expected::Missing, |oid| Expected::Value(RefValue::Id(oid)));
        let update = RefUpdate::new("HEAD", Change::Set(RefValue::Id(oid)), Some(log));
        let updates = [update.expecting(expected)];
        repo.update_refs(&updates)
            .await
            .map_err(CommitError::Head)?;
        Ok(Committed { oid, reencoded })
    }
}

/// `i18n.commitEncoding`, or `None` if it is UTF-8 or not set.
///
/// * `config`: the repository's configuration.
pub fn commit_encoding(config: &Config) -> Result<Option<&[u8]>, ConfigError> {
    let encoding = config.string("i18n.commitencoding")?;
    Ok(encoding.filter(|name| !is_utf8(name)))
}

/// `is_encoding_utf8`
fn is_utf8(name: &[u8]) -> bool {
    [&b"utf-8"[..], b"utf8"].contains(&&name.to_ascii_lowercase()[..])
}

/// `ensure_utf8`: take every byte that is not part of valid UTF-8 for
/// Latin-1. Code points that are guaranteed not to be characters are not valid
/// either.
fn to_utf8(data: &[u8]) -> Vec<u8> {
    let is_character =
        |&c: &char| u32::from(c) & 0xfffe != 0xfffe && !('\u{fdd0}'..='\u{fdef}').contains(&c);
    let mut fixed = String::with_capacity(data.len());
    let mut rest = data;
    while let Some(&first) = rest.first() {
        let mut starts = (1..=4).filter_map(|len| str::from_utf8(rest.get(..len)?).ok());
        let next = starts.next().and_then(|text| text.chars().next());
        let next = next.filter(is_character);
        fixed.push(next.unwrap_or(first.into()));
        rest = &rest[next.map_or(1, char::len_utf8)..];
    }
    fixed.into_bytes()
}

/// `wt_status_get_state`, as far as `git commit` needs it: a file which shows
/// that the next commit concludes a merge, a cherry-pick, a revert or a
/// squash. [`NewCommit`] cannot do that. Git takes parents, an author or a
/// message from these files, and removes them.
///
/// * `git_dir`: the git directory.
#[maybe_async::maybe_async]
pub async fn unfinished_operation(git_dir: &Path) -> io::Result<Option<&'static str>> {
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "SQUASH_MSG",
        "MERGE_MSG",
    ] {
        match fs::symlink_metadata(&git_dir.join(name)).await {
            Ok(_) => return Ok(Some(name)),
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::to_utf8;

    #[test]
    fn invalid_utf8_is_latin1() {
        for (data, expected) in [
            (&b"plain"[..], "plain"),
            ("é€😀".as_bytes(), "é€😀"),
            (b"caf\xe9", "café"),
            (b"\xc3\xa9\xe9\xc3", "ééÃ"),
            (b"\xed\xa0\x80", "í\u{a0}\u{80}"),
            (b"\xef\xbf\xbe", "ï¿¾"),
            (b"\xef\xb7\x90", "ï·\u{90}"),
        ] {
            assert_eq!(to_utf8(data), expected.as_bytes(), "{data:?}");
        }
    }
}
