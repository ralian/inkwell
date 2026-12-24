//! Commits, trees and tags as values, from `commit.c`, `tag.c` and
//! `tree-walk.c`.
//!
//! Each is parsed from the bytes that
//! [`ObjectStore::read_object`](crate::odb::ObjectStore::read_object)
//! returns, and refers to others by ID. `docs/departures/caching.md` says why.

use crate::ctype::is_space;
use crate::hash::{HashAlgo, ObjectId};
use crate::odb::{ObjectType, OidPrefix};

/// The type bits of an entry's mode (`S_IFMT`).
const TYPE_BITS: u32 = 0o170_000;

/// `struct commit`: what is stored in a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// The top-level tree.
    pub tree: ObjectId,
    /// The parents, the first one first. Those that a shallow clone left out
    /// are listed too.
    pub parents: Vec<ObjectId>,
    /// `Name <email> 1700000000 +0100`. Empty if it is missing.
    pub author: Vec<u8>,
    /// Like `author`.
    pub committer: Vec<u8>,
    /// Everything after the headers.
    pub message: Vec<u8>,
}

/// `struct tag`: what is stored in an annotated tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// The object that is tagged.
    pub object: ObjectId,
    /// Its type.
    pub kind: ObjectType,
    /// The name of the tag.
    pub name: Vec<u8>,
    /// `Name <email> 1700000000 +0100`. Empty if it is missing.
    pub tagger: Vec<u8>,
}

/// `struct name_entry`: one entry of a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeEntry<'a> {
    /// The type and permissions, such as `0o100644`.
    pub mode: u32,
    /// The name, without directories.
    pub name: &'a [u8],
    /// The object.
    pub oid: ObjectId,
}

impl TreeEntry<'_> {
    /// `S_ISDIR`: whether this is another tree.
    pub fn is_tree(&self) -> bool {
        self.mode & TYPE_BITS == 0o040_000
    }

    /// `S_ISREG`: whether this is a regular file.
    pub fn is_file(&self) -> bool {
        self.mode & TYPE_BITS == 0o100_000
    }

    /// `S_ISLNK`: whether this is a symbolic link.
    pub fn is_symlink(&self) -> bool {
        self.mode & TYPE_BITS == 0o120_000
    }
}

impl Commit {
    /// `parse_commit_buffer`: read a commit. `None` if the tree or a parent
    /// is damaged; other headers may be missing.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `data`: the object's contents.
    pub fn parse(algo: HashAlgo, data: &[u8]) -> Option<Self> {
        let mut rest = data;
        let tree = oid_header(algo, &mut rest, b"tree ")?;
        let mut parents = Vec::new();
        while rest.starts_with(b"parent ") {
            parents.push(oid_header(algo, &mut rest, b"parent ")?);
        }
        let author = header(&mut rest, b"author ").unwrap_or_default().to_vec();
        let committer = header(&mut rest, b"committer ");
        let message = data.windows(2).position(|pair| pair == b"\n\n");
        Some(Self {
            tree,
            parents,
            author,
            committer: committer.unwrap_or_default().to_vec(),
            message: message.map_or(Vec::new(), |at| data[at + 2..].to_vec()),
        })
    }

    /// `parse_commit_date`: when it was committed, in seconds since the
    /// epoch, or 0 if that is damaged.
    pub fn date(&self) -> u64 {
        date_of(&self.committer).map_or(0, |(time, _)| time)
    }

    /// `format_subject`: the first paragraph of the message as one line.
    pub fn subject(&self) -> Vec<u8> {
        subject(&self.message)
    }
}

/// `format_subject`: the first paragraph of a message as one line.
///
/// * `message`: the message of a commit.
pub fn subject(message: &[u8]) -> Vec<u8> {
    let lines = message.split(|&byte| byte == b'\n');
    let lines = lines.map(|line| line.trim_ascii_end());
    let lines: Vec<_> = lines
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty())
        .collect();
    lines.join(&b' ')
}

impl Tag {
    /// `parse_tag_buffer`: read a tag. `None` if it is damaged.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `data`: the object's contents.
    pub fn parse(algo: HashAlgo, data: &[u8]) -> Option<Self> {
        let mut rest = data;
        let object = oid_header(algo, &mut rest, b"object ")?;
        let kind = ObjectType::from_name(header(&mut rest, b"type ")?)?;
        let name = header(&mut rest, b"tag ")?.to_vec();
        let tagger = header(&mut rest, b"tagger ").unwrap_or_default().to_vec();
        Some(Self {
            object,
            kind,
            name,
            tagger,
        })
    }
}

/// `split_ident_line`, the end of it: the time and time zone of
/// `Name <email> 1700000000 +0100`. The zone is written as a decimal number,
/// such as `-130` for `-0130`, and 0 if it is damaged.
///
/// * `ident`: the author, committer or tagger.
pub fn date_of(ident: &[u8]) -> Option<(u64, i32)> {
    let end = ident.iter().rposition(|&byte| byte == b'>')? + 1;
    let mut fields = ident[end..]
        .split(|&byte| is_space(byte))
        .filter(|field| !field.is_empty());
    let digits = fields.next()?;
    let len = digits.iter().take_while(|byte| byte.is_ascii_digit());
    let time = std::str::from_utf8(&digits[..len.count()]).ok()?;
    let zone = fields.next().map(std::str::from_utf8);
    let zone = zone.and_then(Result::ok).map(str::parse);
    Some((
        time.parse().ok()?,
        zone.and_then(Result::ok).unwrap_or_default(),
    ))
}

/// `tree_entry`: the entries of a tree, or `None` if it is damaged.
///
/// * `algo`: the repository's hash algorithm.
/// * `data`: the object's contents.
pub fn parse_tree(algo: HashAlgo, data: &[u8]) -> Option<Vec<TreeEntry<'_>>> {
    let mut rest = data;
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let mode = std::str::from_utf8(take_until(&mut rest, b' ')?).ok()?;
        let mode = u32::from_str_radix(mode, 8).ok()?;
        let name = take_until(&mut rest, 0)?;
        let oid = ObjectId::from_raw(algo, rest)?;
        rest = &rest[algo.rawsz()..];
        entries.push(TreeEntry { mode, name, oid });
    }
    Some(entries)
}

/// The bytes before `end`, which is skipped.
fn take_until<'a>(rest: &mut &'a [u8], end: u8) -> Option<&'a [u8]> {
    let at = rest.iter().position(|&byte| byte == end)?;
    let taken = &rest[..at];
    *rest = &rest[at + 1..];
    Some(taken)
}

/// The rest of the next line if it starts with `key`.
fn header<'a>(rest: &mut &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let mut value = rest.strip_prefix(key)?;
    let line = take_until(&mut value, b'\n')?;
    *rest = value;
    Some(line)
}

fn oid_header(algo: HashAlgo, rest: &mut &[u8], key: &[u8]) -> Option<ObjectId> {
    let hex = header(rest, key)?;
    let prefix = OidPrefix::parse(algo, hex).filter(|prefix| prefix.len() == algo.hexsz())?;
    Some(*prefix.first())
}

#[cfg(test)]
mod tests {
    use super::{Commit, Tag, date_of};
    use crate::hash::HashAlgo;
    use crate::odb::ObjectType;

    #[test]
    fn commits_and_tags_are_parsed() {
        let algo = HashAlgo::Sha1;
        let (one, two) = ("1".repeat(40), "2".repeat(40));
        let text = format!(
            "tree {one}\nparent {two}\nparent {one}\nauthor A <a> 5 +0100\n\
             committer B <b> 7 -0130\ngpgsig x\n y\n\n\nsub\nject \n\nbody\n"
        );
        let commit = Commit::parse(algo, text.as_bytes()).unwrap();
        assert_eq!(commit.parents.len(), 2);
        assert_eq!((commit.date(), commit.author.len()), (7, 13));
        assert_eq!(commit.subject(), b"sub ject");
        assert_eq!(date_of(&commit.committer), Some((7, -130)));
        assert_eq!(Commit::parse(algo, &text.as_bytes()[1..]), None);
        let bare = Commit::parse(algo, format!("tree {one}\n").as_bytes()).unwrap();
        assert_eq!((bare.date(), bare.message.len()), (0, 0));
        let short = format!("tree {one}\nparent {}\n", &two[1..]);
        assert_eq!(Commit::parse(algo, short.as_bytes()), None);

        let text = format!("object {one}\ntype tree\ntag v1\ntagger A <a> 5 +0000\n\n");
        let tag = Tag::parse(algo, text.as_bytes()).unwrap();
        assert_eq!((tag.kind, &tag.name[..]), (ObjectType::Tree, &b"v1"[..]));
        assert_eq!(Tag::parse(algo, b"object 1\n"), None);
    }
}
