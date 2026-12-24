//! What `git commit --amend` keeps of the commit that it replaces.

use std::io;

use super::is_utf8;
use crate::hash::ObjectId;
use crate::object::Commit;
use crate::odb::{ObjectStore, ObjectType};
use crate::refs::RefStore;
use crate::repository::Repository;

/// Headers with a field of their own in [`NewCommit`](super::NewCommit), and
/// signatures, which would not match the new commit.
const NOT_EXTRA: [&[u8]; 7] = [
    b"tree",
    b"parent",
    b"author",
    b"committer",
    b"encoding",
    b"gpgsig",
    b"gpgsig-sha256",
];

/// A commit that another one is to replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replaced {
    /// The parents, which the new commit gets too. As in git, there are none
    /// if a shallow clone left them out.
    pub parents: Vec<ObjectId>,
    /// `Name <email> 1700000000 +0100`. See
    /// [`IdentVars::from_line`](crate::ident::IdentVars::from_line).
    pub author: Vec<u8>,
    /// The message, without empty lines at the start.
    pub message: Vec<u8>,
    /// The encoding of the author and the message, or `None` for UTF-8.
    pub encoding: Option<Vec<u8>>,
    /// Whole lines, for [`NewCommit::extra_headers`](super::NewCommit).
    pub extra_headers: Vec<u8>,
}

impl Replaced {
    /// Read the commit. `None` if it is not stored, or is not a commit.
    ///
    /// * `repo`: the repository.
    /// * `oid`: the commit's ID.
    #[maybe_async::maybe_async]
    pub async fn read<O: ObjectStore, R: RefStore>(
        repo: &Repository<O, R>,
        oid: &ObjectId,
    ) -> io::Result<Option<Self>> {
        let algo = repo.hash_algo();
        let Some((ObjectType::Commit, data)) = repo.read_object(oid).await? else {
            return Ok(None);
        };
        let commit = Commit::parse(algo, &data).ok_or_else(|| {
            let message = format!("bogus commit object {oid}");
            io::Error::new(io::ErrorKind::InvalidData, message)
        })?;
        let is_shallow = repo.shallow(algo).await?.contains(oid);
        let (encoding, extra_headers) = headers(&data);
        Ok(Some(Self {
            parents: if is_shallow {
                Vec::new()
            } else {
                commit.parents
            },
            author: commit.author,
            message: skip_blank_lines(&commit.message).to_vec(),
            encoding,
            extra_headers,
        }))
    }

    /// Whether text of this commit has to be converted, which is not ported,
    /// before it can be stored in another encoding.
    ///
    /// * `text`: the author or the message.
    /// * `encoding`: the encoding of the new commit, or `None` for UTF-8.
    pub fn needs_conversion(&self, text: &[u8], encoding: Option<&[u8]>) -> bool {
        let same = match (self.encoding.as_deref(), encoding) {
            (Some(old), Some(new)) => old.eq_ignore_ascii_case(new),
            (old, new) => old == new,
        };
        // Some encodings have only ASCII bytes, but then they use escapes.
        let is_plain = |&byte: &u8| byte.is_ascii() && byte != 0x1b;
        !same && !text.iter().all(is_plain)
    }
}

/// `read_commit_extra_header_lines`: the encoding, unless it is UTF-8, and the
/// lines of all headers that are not in [`NOT_EXTRA`].
fn headers(data: &[u8]) -> (Option<Vec<u8>>, Vec<u8>) {
    let mut encoding = None;
    let mut extra = Vec::new();
    let mut is_extra = false;
    let lines = data.split_inclusive(|&byte| byte == b'\n');
    for line in lines.take_while(|line| line != b"\n") {
        // Others continue the header before.
        if !line.starts_with(b" ") {
            let text = line.strip_suffix(b"\n").unwrap_or(line);
            let mut parts = text.splitn(2, |&byte| byte == b' ');
            let key = parts.next().unwrap_or_default();
            is_extra = !NOT_EXTRA.contains(&key);
            if key == b"encoding" && encoding.is_none() {
                encoding = parts.next().map(<[u8]>::to_vec);
            }
        }
        if is_extra {
            extra.extend(line);
        }
    }
    (encoding.filter(|name| !is_utf8(name)), extra)
}

/// `skip_blank_lines`.
fn skip_blank_lines(text: &[u8]) -> &[u8] {
    let mut rest = text;
    while let Some(end) = rest.iter().position(|&byte| byte == b'\n') {
        if !rest[..end].iter().all(|&byte| crate::ctype::is_space(byte)) {
            break;
        }
        rest = &rest[end + 1..];
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::{headers, skip_blank_lines};

    #[test]
    fn only_other_headers_are_kept() {
        let data = b"tree 1\nparent 2\nauthor A\ncommitter C\nencoding latin1\n\
                     mergetag object 3\n type commit\n \n text\ngpgsig x\n more\n\
                     odd\nlast 1\n\nmessage 1\n";
        let extra = b"mergetag object 3\n type commit\n \n text\nodd\nlast 1\n";
        assert_eq!(headers(data), (Some(b"latin1".into()), extra.into()));
        assert_eq!(headers(b"encoding UTF-8\n\n"), (None, Vec::new()));
    }

    #[test]
    fn blank_lines_are_skipped() {
        assert_eq!(skip_blank_lines(b"\n \t\n  a\n\nb"), b"  a\n\nb");
        assert_eq!(skip_blank_lines(b"\n\n"), b"");
    }
}
