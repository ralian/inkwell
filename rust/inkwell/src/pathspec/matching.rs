//! Which paths a pathspec matches, from `dir.c`.

use std::io;

use super::{Item, Pathspec};
use crate::attr::{AttrFiles, Attributes};
use crate::odb::ObjectStore;
use crate::read_cache::CacheEntry;
use crate::refs::RefStore;
use crate::wildmatch::{CASEFOLD, PATHNAME, wildmatch};

/// `MATCHED_*`: how a path matches, the closest match last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchKind {
    /// It is in a directory that matches, or everything matches.
    Recursive,
    /// Something in this directory could match. Only for [`Target::Parent`].
    Leading,
    /// A pattern matches it.
    Wildcard,
    /// It is named exactly.
    Exact,
}

/// What a path is that is compared with a pathspec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// Something that is not a directory. `name/` does not match it.
    File,
    /// `DO_MATCH_DIRECTORY`: a directory, or a submodule.
    Directory,
    /// `DO_MATCH_LEADING_PATHSPEC`: a directory that is to be searched. This
    /// can match although nothing in it does. Its attributes do not matter.
    Parent,
}

/// The best match of each pathspec so far, for
/// [`Pathspec::matches_and_mark`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen(Vec<Option<MatchKind>>);

#[maybe_async::maybe_async]
impl Pathspec {
    /// `match_pathspec`: how a path matches, or `None` if it does not or is
    /// excluded.
    ///
    /// * `name`: the path from the top of the work tree.
    /// * `target`: what it is.
    /// * `files`: see [`Self::matches_and_mark`].
    pub async fn matches<O: ObjectStore, R: RefStore>(
        &self,
        name: &[u8],
        target: Target,
        files: &mut AttrFiles<'_, O, R>,
    ) -> io::Result<Option<MatchKind>> {
        let mut seen = Seen::default();
        self.matches_and_mark(name, target, files, &mut seen).await
    }

    /// `ce_path_match`: how an entry of the index matches.
    ///
    /// * `entry`: the entry.
    /// * `files`, `seen`: see [`Self::matches_and_mark`].
    pub async fn matches_entry<O: ObjectStore, R: RefStore>(
        &self,
        entry: &CacheEntry,
        files: &mut AttrFiles<'_, O, R>,
        seen: &mut Seen,
    ) -> io::Result<Option<MatchKind>> {
        let is_dir = entry.is_sparse_dir() || entry.is_gitlink();
        let target = if is_dir {
            Target::Directory
        } else {
            Target::File
        };
        self.matches_and_mark(&entry.name, target, files, seen)
            .await
    }

    /// `match_pathspec` with `seen`: also remember which pathspecs match. One
    /// is marked even if another excludes the path.
    ///
    /// * `name`: the path from the top of the work tree.
    /// * `target`: what it is.
    /// * `files`: where the attributes for `:(attr:...)` come from. They are
    ///   only read if there is such a pathspec.
    /// * `seen`: the marks, for [`Self::unmatched`]. Start with the default,
    ///   and use it only with this pathspec.
    ///
    /// Fails if attributes are needed that cannot be looked up; see
    /// [`Repository::attributes`](crate::repository::Repository::attributes).
    /// `:(attr:builtin_objectmode=...)` needs the file in the work tree.
    pub async fn matches_and_mark<O: ObjectStore, R: RefStore>(
        &self,
        name: &[u8],
        target: Target,
        files: &mut AttrFiles<'_, O, R>,
        seen: &mut Seen,
    ) -> io::Result<Option<MatchKind>> {
        if self.items.is_empty() {
            return Ok(Some(MatchKind::Recursive));
        }
        seen.0.resize(self.items.len(), None);
        let mut attributes = None;
        let mut best = None;
        let marks = self.items.iter().zip(&mut seen.0);
        for (item, mark) in marks.filter(|(item, _)| !item.magic.exclude) {
            let kind = item.matches(name, target);
            // Files can have attributes that their directory does not have.
            if kind.is_some()
                && (target == Target::Parent
                    || item.has_attributes(name, files, &mut attributes).await?)
            {
                *mark = kind.max(*mark);
                best = kind.max(best);
            }
        }
        if best.is_none() {
            return Ok(None);
        }
        for item in self.items.iter().filter(|item| item.magic.exclude) {
            // Whatever may be in a directory, it is not excluded as a whole.
            let is_excluded = if target == Target::Parent {
                item.magic.attributes.is_none() && item.matches(name, Target::Directory).is_some()
            } else {
                item.matches(name, target).is_some()
                    && item.has_attributes(name, files, &mut attributes).await?
            };
            if is_excluded {
                return Ok(None);
            }
        }
        Ok(best)
    }
}

impl Pathspec {
    /// `simplify_away`: whether a path, or something in it, could match. This
    /// can be true although nothing does.
    ///
    /// * `path`: the path, without a `/` at the end.
    pub(crate) fn could_match(&self, path: &[u8]) -> bool {
        let mut included = self.items.iter().filter(|item| !item.magic.exclude);
        self.items.is_empty()
            || included.any(|item| {
                let len = item.literal_len.min(path.len());
                item.is_same(&item.path[..len], &path[..len])
            })
    }

    /// `exclude_matches_pathspec`: whether a pathspec names a path, or
    /// something in it, without a wildcard. Unlike git, this leaves out
    /// pathspecs that exclude paths.
    ///
    /// * `path`: the path, without a `/` at the end.
    pub(crate) fn names(&self, path: &[u8]) -> bool {
        let mut included = self.items.iter().filter(|item| !item.magic.exclude);
        included.any(|item| {
            let literal = &item.path[..item.literal_len];
            let ends = matches!(literal.get(path.len()), None | Some(b'/'));
            ends && item.starts_with(literal, path)
        })
    }

    /// The pathspecs, as they were given, that did not match anything. Those
    /// that exclude paths are left out.
    ///
    /// * `seen`: the marks from [`Self::matches_and_mark`].
    pub fn unmatched(&self, seen: &Seen) -> impl Iterator<Item = &[u8]> {
        self.unmatched_items(seen).map(|item| &item.original[..])
    }

    pub(super) fn unmatched_items(&self, seen: &Seen) -> impl Iterator<Item = &Item> {
        let marks = seen.0.iter().copied().chain(std::iter::repeat(None));
        let items = self.items.iter().zip(marks);
        let unmatched = items.filter(|(item, mark)| mark.is_none() && !item.magic.exclude);
        unmatched.map(|(item, _)| item)
    }
}

impl Item {
    /// `match_pathspec_attrs`: whether a path has the attributes that are
    /// asked for.
    ///
    /// * `name`: the path from the top of the work tree.
    /// * `files`: where to look.
    /// * `found`: the attributes of the path, once they are looked up.
    #[maybe_async::maybe_async]
    async fn has_attributes<O: ObjectStore, R: RefStore>(
        &self,
        name: &[u8],
        files: &mut AttrFiles<'_, O, R>,
        found: &mut Option<Attributes>,
    ) -> io::Result<bool> {
        for (attribute, wanted) in self.magic.attributes.iter().flatten() {
            let has_wanted = if attribute == b"builtin_objectmode" {
                files.object_mode(name).await? == *wanted
            } else {
                if found.is_none() {
                    *found = Some(files.attributes(name).await?);
                }
                let found = found.as_ref();
                found.is_some_and(|found| found.state(attribute) == wanted)
            };
            if !has_wanted {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `match_pathspec_item`, without the attributes.
    fn matches(&self, name: &[u8], target: Target) -> Option<MatchKind> {
        let path = &self.path[..];
        if self.magic.icase && !name.starts_with(&path[..self.prefix_len]) {
            return None;
        }
        if path.is_empty() {
            return Some(MatchKind::Recursive);
        }
        if self.starts_with(name, path) {
            if name.len() == path.len() {
                return Some(MatchKind::Exact);
            }
            if path.ends_with(b"/") || name[path.len()] == b'/' {
                return Some(MatchKind::Recursive);
            }
        }
        let dir = path.strip_suffix(b"/");
        if target != Target::File && dir.is_some_and(|dir| self.is_same(name, dir)) {
            return Some(MatchKind::Exact);
        }
        if self.has_wildcard() && self.matches_pattern(name) {
            return Some(MatchKind::Wildcard);
        }
        (target == Target::Parent && self.is_below(name)).then_some(MatchKind::Leading)
    }

    /// Whether something in the directory `name` could match.
    fn is_below(&self, name: &[u8]) -> bool {
        let dir = name.strip_suffix(b"/").unwrap_or(name);
        let is_parent = self.path.get(dir.len()) == Some(&b'/');
        if is_parent && self.path.len() > name.len() && self.starts_with(&self.path, name) {
            return true;
        }
        self.has_wildcard() && self.starts_with(name, &self.path[..self.literal_len])
    }

    /// `git_fnmatch`: whether the pattern matches all of `name`.
    fn matches_pattern(&self, name: &[u8]) -> bool {
        let (fixed, pattern) = self.path.split_at(self.literal_len);
        if !self.starts_with(name, fixed) {
            return false;
        }
        let rest = &name[fixed.len()..];
        if self.one_star {
            let end = rest.len().checked_sub(pattern.len() - 1);
            return end.is_some_and(|end| self.is_same(&rest[end..], &pattern[1..]));
        }
        let pathname = if self.magic.glob { PATHNAME } else { 0 };
        let casefold = if self.magic.icase { CASEFOLD } else { 0 };
        wildmatch(pattern, rest, pathname | casefold).is_some()
    }

    /// `ps_strcmp`.
    fn is_same(&self, a: &[u8], b: &[u8]) -> bool {
        a == b || self.magic.icase && a.eq_ignore_ascii_case(b)
    }

    /// `ps_strncmp`.
    fn starts_with(&self, text: &[u8], start: &[u8]) -> bool {
        let text = text.get(..start.len());
        text.is_some_and(|text| self.is_same(text, start))
    }
}
