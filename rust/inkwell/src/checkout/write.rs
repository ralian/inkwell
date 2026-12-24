//! Changing the work tree: `unlink_entry`, `checkout_entry` and what they need
//! from `symlinks.c`.

use std::collections::{BTreeSet, HashSet};
use std::io;
use std::path::Path;

use super::parents;
use crate::config::{is_missing, path_from_bytes};
use crate::convert::ToWorktree;
use crate::filter::Source;
use crate::odb::{ObjectStore, ObjectType};
use crate::read_cache::{CacheEntry, IndexRepository, worktree_path};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::statinfo::{S_IFLNK, S_IFMT, Stat};
use crate::tempfile::fs;

/// A file that was written.
pub(super) struct Written {
    /// What `lstat` says about it. `None` for the directory of a submodule.
    pub stat: Option<Stat>,
    /// Why its filter failed, if that is optional.
    pub filter_error: Option<String>,
}

/// Removes and writes files.
pub(super) struct Writer<'a, O, R> {
    repo: &'a Repository<O, R>,
    keep_dir: &'a [u8],
    /// Directories that files were removed from.
    emptied: BTreeSet<Vec<u8>>,
    /// Directories that are known to be there, and not as symbolic links.
    real_dirs: HashSet<Vec<u8>>,
}

#[maybe_async::maybe_async]
impl<'a, O: ObjectStore, R: RefStore> Writer<'a, O, R> {
    /// * `keep_dir`: a directory that is not removed.
    pub fn new(repo: &'a Repository<O, R>, keep_dir: &'a [u8]) -> Self {
        Self {
            repo,
            keep_dir,
            emptied: BTreeSet::new(),
            real_dirs: HashSet::new(),
        }
    }

    /// `unlink_entry`: remove the file of an entry, if it is there.
    pub async fn remove(&mut self, entry: &CacheEntry) -> io::Result<()> {
        // Behind a symbolic link are other files.
        for dir in parents(&entry.name) {
            if !self.is_real_dir(dir).await {
                return Ok(());
            }
        }
        let path = worktree_path(self.repo.worktree(), &entry.name);
        let removed = if entry.is_gitlink() {
            fs::remove_dir(&path).await
        } else {
            fs::remove_file(&path).await
        };
        match removed {
            Err(error) if !is_missing(&error) => return Err(error),
            _ => {}
        }
        let dirs = parents(&entry.name).map(<[u8]>::to_vec);
        self.emptied.extend(dirs);
        Ok(())
    }

    /// `remove_scheduled_dirs`: remove the directories that are empty now.
    pub async fn remove_empty_dirs(&mut self) {
        // Those inside others come first.
        for dir in std::mem::take(&mut self.emptied).into_iter().rev() {
            if dir != self.keep_dir {
                // This fails if there is something left.
                let _ = fs::remove_dir(&worktree_path(self.repo.worktree(), &dir)).await;
            }
        }
        self.real_dirs.clear();
    }

    /// Whether a directory exists and is not a symbolic link. Those above it
    /// have to be known to be real.
    async fn is_real_dir(&mut self, dir: &[u8]) -> bool {
        if self.real_dirs.contains(dir) {
            return true;
        }
        let metadata = fs::symlink_metadata(&worktree_path(self.repo.worktree(), dir)).await;
        let is_real = metadata.is_ok_and(|metadata| metadata.is_dir());
        if is_real {
            self.real_dirs.insert(dir.to_vec());
        }
        is_real
    }

    /// `create_directories`: make the directories above a path. A file or link
    /// in the way is removed.
    async fn create_parents(&mut self, path: &[u8]) -> io::Result<()> {
        for dir in parents(path) {
            if self.is_real_dir(dir).await {
                continue;
            }
            let real = worktree_path(self.repo.worktree(), dir);
            let mut created = fs::create_dir(&real).await;
            if created
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists)
            {
                fs::remove_file(&real).await?;
                created = fs::create_dir(&real).await;
            }
            created.map_err(|error| {
                let dir = dir.escape_ascii();
                let message = format!("cannot create directory at '{dir}': {error}");
                io::Error::new(error.kind(), message)
            })?;
            self.real_dirs.insert(dir.to_vec());
        }
        Ok(())
    }

    /// `checkout_entry` with `force`: write the file of an entry, in place of
    /// anything that is there.
    ///
    /// * `how`: how to convert it, if it is a regular file.
    /// * `source`: where it is from, for its filter.
    pub async fn write(
        &mut self,
        entry: &CacheEntry,
        how: Option<&ToWorktree>,
        source: Source,
    ) -> io::Result<Written> {
        let path = worktree_path(self.repo.worktree(), &entry.name);
        self.create_parents(&entry.name).await?;
        let old = match fs::symlink_metadata(&path).await {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let is_dir = old.as_ref().is_some_and(|old| old.is_dir());
        if entry.is_gitlink() && is_dir {
            return Ok(Written {
                stat: None,
                filter_error: None,
            });
        }
        if is_dir {
            remove_tree(&path).await?;
        } else if old.is_some() {
            fs::remove_file(&path).await.map_err(|error| {
                io::Error::new(error.kind(), format!("unable to unlink old file: {error}"))
            })?;
        }

        let mut filter_error = None;
        if entry.is_gitlink() {
            fs::create_dir(&path).await?;
        } else {
            let object = self.repo.read_object(&entry.oid).await?;
            let blob = object.filter(|(kind, _)| *kind == ObjectType::Blob);
            let (_, mut data) = blob.ok_or_else(|| {
                let message = format!("unable to read blob {}", entry.oid);
                io::Error::new(io::ErrorKind::NotFound, message)
            })?;
            if let Some(how) = how {
                let (conversion, filters) = (self.repo.conversion(), self.repo.filters());
                let smudged = conversion.smudge(&entry.name, data, how, source, filters);
                (data, filter_error) = smudged.await?;
            }
            let is_link = entry.mode & S_IFMT == S_IFLNK;
            if is_link && self.repo.index_config().has_symlinks {
                fs::symlink(&path_from_bytes(&data), &path).await?;
            } else {
                create_file(&path, entry.mode, &data).await?;
            }
        }
        // `fill_stat_cache_info`
        let metadata = fs::symlink_metadata(&path).await?;
        Ok(Written {
            stat: Some(Stat::from(&metadata)),
            filter_error,
        })
    }
}

/// `create_file` and `write_in_full`. The umask decides who may read it.
#[maybe_async::maybe_async]
async fn create_file(path: &Path, mode: u32, data: &[u8]) -> io::Result<()> {
    let mode = if mode & 0o100 != 0 { 0o777 } else { 0o666 };
    let mut file = fs::create_new(path, mode).await?;
    fs::write_all(&mut file, data).await?;
    fs::close(file).await
}

/// `remove_subtree`
#[maybe_async::maybe_async]
async fn remove_tree(path: &Path) -> io::Result<()> {
    let mut dirs = vec![path.to_owned()];
    let mut next = 0;
    while let Some(dir) = dirs.get(next).cloned() {
        next += 1;
        for (name, kind) in fs::entries(&dir).await? {
            let path = dir.join(name);
            if kind.is_dir() {
                dirs.push(path);
            } else {
                fs::remove_file(&path).await?;
            }
        }
    }
    for dir in dirs.iter().rev() {
        fs::remove_dir(dir).await?;
    }
    Ok(())
}
