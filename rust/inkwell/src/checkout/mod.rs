//! Changing the index and the work tree from one tree to another, from
//! `unpack-trees.c` and `entry.c`.
//!
//! [`TreeSwitch::apply`] does what `git switch` does to files. It checks
//! everything first, so that it either changes nothing or goes through.
//! `plan/switch.md` lists what differs from git.

mod check;
mod local;
mod merge;
mod write;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::io;

use crate::attr::AttrFiles;
use crate::convert::{ToWorktree, unsupported};
use crate::dir::Excludes;
use crate::filter::Source;
use crate::hash::ObjectId;
use crate::odb::ObjectStore;
use crate::pathspec::Pathspec;
use crate::read_cache::{CacheEntry, IndexRepository, IndexState};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::statinfo::{S_IFLNK, S_IFMT, S_IFREG};

use check::Checker;
pub use local::{LocalChange, LocalStatus, local_changes};
use merge::Action;
use write::Writer;

/// What happens to files that differ from the index, and to staged changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalChanges {
    /// `twoway_merge`: they stay, and nothing is changed if one of them is in
    /// the way.
    #[default]
    Keep,
    /// `oneway_merge` with `UNPACK_RESET_PROTECT_UNTRACKED`: they are lost, and
    /// so is what replaced a tracked file. Other untracked files are not.
    Discard,
    /// `UNPACK_RESET_OVERWRITE_UNTRACKED`: untracked files in the way are lost,
    /// too.
    DiscardAll,
}

/// `struct unpack_trees_options`: a change from one tree to another.
#[derive(Clone, Copy, Debug)]
pub struct TreeSwitch<'a> {
    /// The tree that the index was made from, or `None` for an empty one. Only
    /// [`LocalChanges::Keep`] needs it.
    pub old: Option<ObjectId>,
    /// The tree to change to, or `None` for an empty one.
    pub new: Option<ObjectId>,
    /// What happens to local changes.
    pub local_changes: LocalChanges,
    /// Which untracked files are ignored. These are overwritten.
    pub excludes: &'a Excludes,
    /// `startup_info->original_cwd`: a directory that is not removed, because
    /// the user is in it, without a `/` at the end. Empty for none.
    pub keep_dir: &'a [u8],
    /// The full name of the ref that is checked out, for filters.
    pub ref_name: Option<&'a [u8]>,
    /// The commit that is checked out, for filters.
    pub commit: Option<ObjectId>,
}

/// Why paths are in the way, in the order in which git lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Obstacle {
    /// `ERROR_WOULD_OVERWRITE`: changes to the file are staged.
    StagedChanges,
    /// `ERROR_NOT_UPTODATE_FILE`: the file has changes that are not staged.
    LocalChanges,
    /// `ERROR_NOT_UPTODATE_DIR`: there are untracked files in a directory that
    /// would become a file.
    DirectoryNotClean,
    /// `ERROR_CWD_IN_THE_WAY`: [`TreeSwitch::keep_dir`] would become a file.
    KeptDirectory,
    /// `ERROR_WOULD_LOSE_UNTRACKED_OVERWRITTEN`: an untracked file would be
    /// overwritten.
    UntrackedOverwritten,
    /// `ERROR_WOULD_LOSE_UNTRACKED_REMOVED`: an untracked file would be removed.
    UntrackedRemoved,
}

/// The paths that are in the way.
pub type Rejected = BTreeMap<Obstacle, BTreeSet<Vec<u8>>>;

/// Why [`TreeSwitch::apply`] changed nothing.
#[derive(Debug)]
#[non_exhaustive]
pub enum CheckoutError {
    /// These paths are in the way.
    Rejected(Rejected),
    /// Something could not be read, or is not supported
    /// ([`io::ErrorKind::Unsupported`]).
    Io(io::Error),
}

impl fmt::Display for CheckoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(paths) => {
                let count: usize = paths.values().map(BTreeSet::len).sum();
                write!(f, "{count} paths in the work tree are in the way")
            }
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for CheckoutError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(_) => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for CheckoutError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A file that is not as it should be after [`TreeSwitch::apply`].
#[derive(Debug)]
pub struct FileProblem {
    /// Its path.
    pub path: Vec<u8>,
    /// What happened.
    pub kind: ProblemKind,
    /// Why, for the user.
    pub reason: String,
}

/// What went wrong with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    /// It could not be written, so it is missing. Git then fails in the end.
    NotWritten,
    /// It could not be removed, so it is untracked now. Git warns.
    NotRemoved,
    /// It was written without its filter, which failed but is optional. Git
    /// prints an error, but does not fail.
    NotFiltered,
}

/// An entry that is to be written.
struct Update {
    path: Vec<u8>,
    /// How to convert it, if it is a regular file.
    how: Option<ToWorktree>,
}

impl TreeSwitch<'_> {
    /// `unpack_trees` and `check_updates`: change the index and the work tree.
    ///
    /// * `repo`: the repository.
    /// * `index`: its index, which the caller has locked and refreshed, and
    ///   writes afterwards.
    ///
    /// If this fails, nothing was changed. Once files are being written it goes
    /// on to the end, and returns what did not work.
    ///
    /// Fails with [`io::ErrorKind::Unsupported`] for a sparse index, if
    /// `core.ignoreCase` is set, and for new files that need a conversion that
    /// is not ported.
    #[maybe_async::maybe_async]
    pub async fn apply<O: ObjectStore, R: RefStore>(
        &self,
        repo: &Repository<O, R>,
        index: &mut IndexState,
    ) -> Result<Vec<FileProblem>, CheckoutError> {
        if index.is_sparse() {
            return Err(unsupported("a sparse index is not supported").into());
        }
        if repo.index_config().ignore_case {
            return Err(unsupported("core.ignoreCase is not supported").into());
        }
        let actions = self.actions(repo, index).await?;
        let removed = actions
            .iter()
            .filter(|(_, action)| matches!(action, Action::Remove(_)))
            .map(|(path, _)| path.clone());
        let removed: HashSet<_> = removed.collect();
        let everything = Pathspec::default();
        let mut checker = Checker::new(repo, index, self, &removed, &everything).await?;
        let mut rejected = HashSet::new();
        for (path, action) in &actions {
            // Like git, say nothing more about what is below a file.
            if parents(path).any(|dir| rejected.contains(dir)) {
                continue;
            }
            if !checker.check(path, action).await? {
                rejected.insert(&path[..]);
            }
        }
        let rejected = checker.finish(&actions);
        if !rejected.is_empty() {
            return Err(CheckoutError::Rejected(rejected));
        }

        let mut gone = Vec::new();
        let mut paths = Vec::new();
        let mut changes = BTreeMap::new();
        for (path, action) in actions {
            match action {
                Action::Remove(old) => {
                    gone.push(old);
                    changes.insert(path, None);
                }
                Action::Write { new, .. } | Action::Rewrite(new) => {
                    paths.push(path.clone());
                    changes.insert(path, Some(new));
                }
                Action::Reject | Action::StayAbsent => {}
            }
        }
        let mut result = index.clone();
        result.replace_paths(changes);
        let updates = self.updates(repo, &result, &removed, paths).await?;
        *index = result;
        Ok(self.write(repo, index, &gone, updates).await)
    }

    /// Find out how the new files are to be converted. Fails if that is not
    /// possible for one of them.
    #[maybe_async::maybe_async]
    async fn updates<O: ObjectStore, R: RefStore>(
        &self,
        repo: &Repository<O, R>,
        index: &IndexState,
        removed: &HashSet<Vec<u8>>,
        paths: Vec<Vec<u8>>,
    ) -> io::Result<Vec<Update>> {
        let mut attributes = AttrFiles::for_checkout(repo, index, removed);
        let mut updates = Vec::with_capacity(paths.len());
        for path in paths {
            let mode = entry_at(index, &path).map_or(0, |(_, entry)| entry.mode & S_IFMT);
            let how = if mode == S_IFREG {
                let attributes = attributes.attributes(&path).await?;
                Some(repo.conversion().to_worktree(&path, &attributes)?)
            } else {
                None
            };
            if cfg!(not(unix)) && mode == S_IFLNK && repo.index_config().has_symlinks {
                return Err(unsupported("symbolic links are not supported here"));
            }
            updates.push(Update { path, how });
        }
        Ok(updates)
    }

    /// `check_updates`
    #[maybe_async::maybe_async]
    async fn write<O: ObjectStore, R: RefStore>(
        &self,
        repo: &Repository<O, R>,
        index: &mut IndexState,
        gone: &[CacheEntry],
        updates: Vec<Update>,
    ) -> Vec<FileProblem> {
        let mut problems = Vec::new();
        let mut writer = Writer::new(repo, self.keep_dir);
        for entry in gone {
            if let Err(error) = writer.remove(entry).await {
                problems.push(FileProblem {
                    path: entry.name.clone(),
                    kind: ProblemKind::NotRemoved,
                    reason: error.to_string(),
                });
            }
        }
        writer.remove_empty_dirs().await;
        let assume_unchanged = repo.index_config().assume_unchanged;
        for Update { path, how } in updates {
            let Some((pos, entry)) = entry_at(index, &path) else {
                continue;
            };
            let source = Source {
                ref_name: self.ref_name.map(<[u8]>::to_vec),
                commit: self.commit,
                blob: Some(entry.oid),
            };
            let problem = match writer.write(entry, how.as_ref(), source).await {
                Ok(written) => {
                    if let Some(stat) = written.stat {
                        index.mark_written(pos, &stat, assume_unchanged);
                    }
                    let reason = written.filter_error;
                    reason.map(|reason| (ProblemKind::NotFiltered, reason))
                }
                Err(error) => Some((ProblemKind::NotWritten, error.to_string())),
            };
            problems.extend(problem.map(|(kind, reason)| FileProblem { path, kind, reason }));
        }
        problems
    }
}

/// The entry of a path that is not unmerged, and its position.
fn entry_at<'a>(index: &'a IndexState, path: &[u8]) -> Option<(usize, &'a CacheEntry)> {
    let pos = index.name_pos(path).ok()?;
    Some((pos, &index.entries()[pos]))
}

/// The directories above a path, the nearest last, without a `/` at the end.
fn parents(path: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
    let slashes = path.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
    slashes.map(|(end, _)| &path[..end])
}
