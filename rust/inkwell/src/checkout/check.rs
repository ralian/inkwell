//! Whether anything would be lost: `verify_uptodate` and `verify_absent`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;

use super::merge::{Action, LOOK_AT_ALL};
use super::{LocalChanges, Obstacle, Rejected, TreeSwitch, entry_at, parents};
use crate::dir::{IgnoreRules, find_untracked};
use crate::odb::ObjectStore;
use crate::pathspec::{GlobalMagic, Pathspec, Seen};
use crate::read_cache::{
    CE_SKIP_WORKTREE, CE_UPTODATE, CE_VALID, CacheEntry, IndexRepository, IndexState, worktree_path,
};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::statinfo::Stat;
use crate::tempfile::fs;

/// What a directory above a path is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parent {
    Directory,
    Missing,
    /// A file or a symbolic link.
    Other,
}

/// Looks at files, and collects those that are in the way.
pub(super) struct Checker<'a, O, R> {
    repo: &'a Repository<O, R>,
    index: &'a IndexState,
    switch: &'a TreeSwitch<'a>,
    /// The paths that are removed anyway.
    removed: &'a HashSet<Vec<u8>>,
    /// The directories that were looked at.
    parents: HashMap<Vec<u8>, Parent>,
    rules: IgnoreRules<'a, O, R>,
    rejected: Rejected,
}

#[maybe_async::maybe_async]
impl<'a, O: ObjectStore, R: RefStore> Checker<'a, O, R> {
    /// * `removed`: the paths that the switch removes.
    /// * `everything`: a pathspec that matches everything.
    pub async fn new(
        repo: &'a Repository<O, R>,
        index: &'a IndexState,
        switch: &'a TreeSwitch<'a>,
        removed: &'a HashSet<Vec<u8>>,
        everything: &'a Pathspec,
    ) -> io::Result<Self> {
        Ok(Self {
            repo,
            index,
            switch,
            removed,
            parents: HashMap::new(),
            rules: IgnoreRules::new(repo, index, everything, switch.excludes).await?,
            rejected: BTreeMap::new(),
        })
    }

    /// Check what an action would overwrite or remove. Returns whether nothing
    /// is in the way.
    pub async fn check(&mut self, path: &[u8], action: &Action) -> io::Result<bool> {
        match action {
            Action::Reject => {
                self.reject(Obstacle::StagedChanges, path);
                Ok(false)
            }
            Action::StayAbsent => {
                let removed = Some(Obstacle::UntrackedRemoved);
                self.check_absent(path, false, removed).await
            }
            Action::Remove(old) => {
                let is_absent = self.check_absent(path, old.is_gitlink(), None).await?;
                Ok(is_absent && self.check_unchanged(old).await?)
            }
            Action::Write { old: Some(old), .. } => self.check_unchanged(old).await,
            Action::Write { new, old: None } => {
                let overwritten = Some(Obstacle::UntrackedOverwritten);
                self.check_absent(path, new.is_gitlink(), overwritten).await
            }
            Action::Rewrite(_) => Ok(true),
        }
    }

    /// `verify_uptodate`: a file that is replaced must not have changes.
    async fn check_unchanged(&mut self, entry: &CacheEntry) -> io::Result<bool> {
        let is_known = entry.has(CE_UPTODATE) || self.switch.local_changes != LocalChanges::Keep;
        if is_known && !entry.has(CE_VALID | CE_SKIP_WORKTREE) {
            return Ok(true);
        }
        let path = worktree_path(self.repo.worktree(), &entry.name);
        let is_unchanged = match fs::symlink_metadata(&path).await {
            // Submodules may be at any commit.
            Ok(_) if entry.is_gitlink() => true,
            Ok(metadata) => {
                let stat = Stat::from(&metadata);
                let changed = self.index.match_stat(self.repo, entry, &stat, &LOOK_AT_ALL);
                changed.await == 0
            }
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if !is_unchanged {
            self.reject(Obstacle::LocalChanges, &entry.name);
        }
        Ok(is_unchanged)
    }

    /// `verify_absent_1`: there must be nothing at a path that would be lost.
    /// Returns whether that is so.
    ///
    /// * `is_module`: whether the entry of the path is a submodule.
    /// * `obstacle`: what an untracked file is, or `None` if only directories
    ///   matter (`verify_absent_if_directory`).
    async fn check_absent(
        &mut self,
        path: &[u8],
        is_module: bool,
        obstacle: Option<Obstacle>,
    ) -> io::Result<bool> {
        if self.switch.local_changes == LocalChanges::DiscardAll {
            return Ok(self.check_kept_dir(path));
        }
        let (path, is_below_file) = match self.blocked(path).await? {
            Some(None) => return Ok(true),
            Some(Some(parent)) => (parent, true),
            None => (path, false),
        };
        let metadata = match fs::symlink_metadata(&worktree_path(self.repo.worktree(), path)).await
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => {
                let message = format!("cannot stat '{}': {error}", path.escape_ascii());
                return Err(io::Error::new(error.kind(), message));
            }
            Ok(metadata) => metadata,
        };
        if self.rules.is_ignored(path, is_module).await? {
            return Ok(true);
        }
        if metadata.is_dir() && !is_below_file {
            return if is_module {
                Ok(true)
            } else {
                self.check_directory(path).await
            };
        }
        match obstacle {
            Some(obstacle) if !self.removed.contains(path) => {
                self.reject(obstacle, path);
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    /// `check_leading_path`: the first directory above a path that is not one.
    /// `Some(None)` if it does not exist, and `None` if all are directories.
    async fn blocked<'p>(&mut self, path: &'p [u8]) -> io::Result<Option<Option<&'p [u8]>>> {
        for dir in parents(path) {
            let kind = match self.parents.get(dir) {
                Some(kind) => *kind,
                None => {
                    let real = worktree_path(self.repo.worktree(), dir);
                    let kind = match fs::symlink_metadata(&real).await {
                        Ok(metadata) if metadata.is_dir() => Parent::Directory,
                        Ok(_) => Parent::Other,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => Parent::Missing,
                        Err(error) => {
                            let message = format!("cannot stat '{}': {error}", dir.escape_ascii());
                            return Err(io::Error::new(error.kind(), message));
                        }
                    };
                    self.parents.insert(dir.to_vec(), kind);
                    kind
                }
            };
            match kind {
                Parent::Directory => {}
                Parent::Missing => return Ok(Some(None)),
                Parent::Other => return Ok(Some(Some(dir))),
            }
        }
        Ok(None)
    }

    /// `verify_clean_subdirectory`, without the tracked files in it: those have
    /// actions of their own, or are found by [`Self::finish`].
    async fn check_directory(&mut self, path: &[u8]) -> io::Result<bool> {
        let literal = GlobalMagic {
            literal: true,
            ..GlobalMagic::default()
        };
        let inside = Pathspec::parse(&[path], b"", self.repo.worktree(), literal).await;
        let inside = inside.map_err(io::Error::other)?;
        let excludes = Some(self.switch.excludes);
        let mut seen = Seen::default();
        let found = find_untracked(self.repo, self.index, &inside, excludes, &mut seen).await?;
        if !found.paths.is_empty() || !found.problems.is_empty() {
            self.reject(Obstacle::DirectoryNotClean, path);
            return Ok(false);
        }
        Ok(self.check_kept_dir(path))
    }
}

impl<O, R> Checker<'_, O, R> {
    fn reject(&mut self, obstacle: Obstacle, path: &[u8]) {
        let paths = self.rejected.entry(obstacle).or_default();
        paths.insert(path.to_vec());
    }

    /// Whether the user is not in a directory that would become a file.
    fn check_kept_dir(&mut self, path: &[u8]) -> bool {
        let rest = self.switch.keep_dir.strip_prefix(path);
        if !path.is_empty() && rest.is_some_and(|rest| matches!(rest, [] | [b'/', ..])) {
            self.reject(Obstacle::KeptDirectory, path);
            return false;
        }
        true
    }

    /// The paths that are in the way. If there are none, this also looks for
    /// entries that stay in the index although a new one needs their place: one
    /// is a file, and the other is below it. Git drops the old ones, and with
    /// them what was staged.
    pub fn finish(mut self, actions: &BTreeMap<Vec<u8>, Action>) -> Rejected {
        if !self.rejected.is_empty() || self.switch.local_changes != LocalChanges::Keep {
            return self.rejected;
        }
        let stays = |path: &[u8]| !actions.contains_key(path);
        let new = actions
            .iter()
            .filter(|(_, action)| matches!(action, Action::Write { old: None, .. }));
        for (path, _) in new {
            let above = parents(path)
                .filter(|dir| entry_at(self.index, dir).is_some() && stays(dir))
                .map(<[u8]>::to_vec);
            let dir = [path, &b"/"[..]].concat();
            let (Ok(start) | Err(start)) = self.index.name_pos(&dir);
            let below = self.index.entries()[start..]
                .iter()
                .take_while(|entry| entry.name.starts_with(&dir))
                .filter(|entry| stays(&entry.name))
                .map(|entry| entry.name.clone());
            let paths: Vec<_> = above.chain(below).collect();
            for path in paths {
                self.reject(Obstacle::StagedChanges, &path);
            }
        }
        self.rejected
    }
}
