//! Which paths a pathspec matches, from `dir.c`.

use super::{Item, Pathspec};
use crate::read_cache::CacheEntry;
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
    /// can match although nothing in it does.
    Parent,
}

/// The best match of each pathspec so far, for
/// [`Pathspec::matches_and_mark`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen(Vec<Option<MatchKind>>);

impl Pathspec {
    /// `match_pathspec`: how a path matches, or `None` if it does not or is
    /// excluded.
    ///
    /// * `name`: the path from the top of the work tree.
    /// * `target`: what it is.
    pub fn matches(&self, name: &[u8], target: Target) -> Option<MatchKind> {
        self.matches_and_mark(name, target, &mut Seen::default())
    }

    /// `ce_path_match`: how an entry of the index matches.
    ///
    /// * `entry`: the entry.
    /// * `seen`: see [`Self::matches_and_mark`].
    pub fn matches_entry(&self, entry: &CacheEntry, seen: &mut Seen) -> Option<MatchKind> {
        let is_dir = entry.is_sparse_dir() || entry.is_gitlink();
        let target = if is_dir {
            Target::Directory
        } else {
            Target::File
        };
        self.matches_and_mark(&entry.name, target, seen)
    }

    /// `match_pathspec` with `seen`: also remember which pathspecs match. One
    /// is marked even if another excludes the path.
    ///
    /// * `name`: the path from the top of the work tree.
    /// * `target`: what it is.
    /// * `seen`: the marks, for [`Self::unmatched`]. Start with the default,
    ///   and use it only with this pathspec.
    pub fn matches_and_mark(
        &self,
        name: &[u8],
        target: Target,
        seen: &mut Seen,
    ) -> Option<MatchKind> {
        if self.items.is_empty() {
            return Some(MatchKind::Recursive);
        }
        seen.0.resize(self.items.len(), None);
        let marks = self.items.iter().zip(&mut seen.0);
        let included = marks.filter(|(item, _)| !item.magic.exclude);
        let best = included.filter_map(|(item, mark)| {
            let kind = item.matches(name, target);
            *mark = kind.max(*mark);
            kind
        });
        let best = best.max()?;
        // Whatever may be in a directory, it is not excluded as a whole.
        let target = match target {
            Target::Parent => Target::Directory,
            target => target,
        };
        let mut excluded = self.items.iter().filter(|item| item.magic.exclude);
        let is_excluded = excluded.any(|item| item.matches(name, target).is_some());
        (!is_excluded).then_some(best)
    }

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
    /// `match_pathspec_item`.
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
