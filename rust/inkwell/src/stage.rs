//! What `git add` and `git reset -- <paths>` do to the index, from
//! `diff-lib.c` and `builtin/reset.c`.
//!
//! [`changed_files`] finds the tracked files to stage, and [`reset_to_tree`]
//! unstages. New files come from
//! [`find_untracked`](crate::dir::find_untracked). `plan/stage.md` lists what
//! differs from git.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use crate::attr::AttrFiles;
use crate::checkout::{LocalChange, LocalStatus};
use crate::config::is_missing;
use crate::convert::unsupported;
use crate::hash::ObjectId;
use crate::object::parse_tree;
use crate::odb::{ObjectStore, ObjectType};
use crate::pathspec::{Pathspec, Seen};
use crate::read_cache::{
    AddOptions, CE_INTENT_TO_ADD, CE_SKIP_WORKTREE, CE_UPTODATE, CE_VALID, CacheEntry,
    IndexRepository, IndexState, LeadingDirs, MatchOptions, worktree_path,
};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::statinfo::{S_IFMT, Stat};
use crate::tempfile::fs;

/// A tracked file that differs from the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    /// The file may have other contents, another type or another mode, or it
    /// is unmerged. It is to be added.
    Modified(Vec<u8>),
    /// The file is gone, or there is a directory instead.
    Deleted(Vec<u8>),
}

/// `run_diff_files` as `add_files_to_cache` uses it: the tracked files that
/// may differ from the index, in its order.
///
/// * `repo`: the repository.
/// * `index`: its index.
/// * `pathspec`: which files to look at.
///
/// Entries with [`CE_SKIP_WORKTREE`] or [`CE_VALID`] count as unchanged. A
/// [`FileChange::Modified`] file can turn out to be the same;
/// [`IndexState::add_file`] tells.
#[maybe_async::maybe_async]
pub async fn changed_files<O: ObjectStore, R: RefStore>(
    repo: &Repository<O, R>,
    index: &IndexState,
    pathspec: &Pathspec,
) -> io::Result<Vec<FileChange>> {
    let options = MatchOptions {
        racy_is_dirty: true,
        ..MatchOptions::default()
    };
    let mut files = AttrFiles::new(repo, index);
    let mut dirs = LeadingDirs::default();
    let mut changes = Vec::new();
    let mut last_unmerged: Option<&[u8]> = None;
    for entry in index.entries() {
        let name = &entry.name[..];
        let is_unmerged = entry.stage() != 0;
        if last_unmerged == Some(name)
            || !is_unmerged && entry.has(CE_UPTODATE | CE_SKIP_WORKTREE | CE_VALID)
            || pathspec
                .matches_entry(entry, &mut files, &mut Seen::default())
                .await?
                .is_none()
        {
            continue;
        }
        last_unmerged = is_unmerged.then_some(name);
        match existing_file(repo, entry, &mut dirs).await? {
            None => changes.push(FileChange::Deleted(name.into())),
            Some(stat)
                if is_unmerged || index.match_stat(repo, entry, &stat, &options).await != 0 =>
            {
                changes.push(FileChange::Modified(name.into()));
            }
            Some(_) => {}
        }
    }
    Ok(changes)
}

/// `check_removed`: the stat data of an entry's file, or `None` if it was
/// removed.
#[maybe_async::maybe_async]
pub(crate) async fn existing_file(
    repo: &impl IndexRepository,
    entry: &CacheEntry,
    dirs: &mut LeadingDirs,
) -> io::Result<Option<Stat>> {
    let path = worktree_path(repo.worktree(), &entry.name);
    let metadata = match fs::symlink_metadata(&path).await {
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => {
            let message = format!("unable to stat '{}': {error}", path.display());
            return Err(io::Error::new(error.kind(), message));
        }
        Ok(metadata) => metadata,
    };
    if dirs.has_symlink(repo.worktree(), &entry.name).await {
        return Ok(None);
    }
    let was_replaced = metadata.is_dir()
        && !entry.is_gitlink()
        && repo.resolve_gitlink(&entry.name).await?.is_none();
    Ok((!was_replaced).then(|| Stat::from(&metadata)))
}

/// `read_from_tree`: make index entries what they are in a tree. Those that
/// are not in the tree are removed.
///
/// * `repo`: the repository.
/// * `index`: its index.
/// * `tree`: the tree, or `None` for an empty one.
/// * `pathspec`: which entries to reset.
/// * `seen`: the pathspecs that match something in the index or the tree are
///   marked here; see [`Pathspec::matches_and_mark`].
///
/// Entries that change have no stat data afterwards; see
/// [`IndexState::refresh`]. Fails with [`io::ErrorKind::Unsupported`] for a
/// sparse index. If it fails, the index may be partly reset.
#[maybe_async::maybe_async]
pub async fn reset_to_tree<O: ObjectStore, R: RefStore>(
    repo: &Repository<O, R>,
    index: &mut IndexState,
    tree: Option<&ObjectId>,
    pathspec: &Pathspec,
    seen: &mut Seen,
) -> io::Result<()> {
    if index.is_sparse() {
        return Err(unsupported("a sparse index is not supported"));
    }
    let mut wanted = match tree {
        Some(tree) => tree_entries(repo, tree, pathspec).await?,
        None => BTreeMap::new(),
    };
    let mut removed = BTreeSet::new();
    let mut unchanged = BTreeSet::new();
    let mut skipped = BTreeSet::new();
    let mut files = AttrFiles::new(repo, index);
    for entry in index.entries() {
        let kind = pathspec.matches_entry(entry, &mut files, seen).await?;
        if kind.is_none() {
            unchanged.insert(entry.name.clone());
            continue;
        }
        let Some(new) = wanted.get(&entry.name) else {
            removed.insert(entry.name.clone());
            continue;
        };
        let is_same = (entry.mode, entry.oid) == (new.mode, new.oid);
        if is_same && entry.stage() == 0 && !entry.has(CE_INTENT_TO_ADD) {
            unchanged.insert(entry.name.clone());
        }
        if entry.has(CE_SKIP_WORKTREE) {
            skipped.insert(entry.name.clone());
        }
    }
    for (name, entry) in &wanted {
        if index.name_is_other(name) {
            let kind = pathspec.matches_entry(entry, &mut files, seen).await?;
            if kind.is_none() {
                unchanged.insert(name.clone());
            }
        }
    }
    wanted.retain(|name, _| !unchanged.contains(name));

    removed
        .iter()
        .try_for_each(|name| index.remove_path(name))?;
    let options = AddOptions {
        ok_to_add: true,
        ok_to_replace: true,
        ..AddOptions::default()
    };
    for (name, mut entry) in wanted {
        if skipped.contains(&name) {
            entry.flags |= CE_SKIP_WORKTREE;
        }
        index.add_entry(entry, options, &repo.index_config().paths)?;
    }
    Ok(())
}

/// What [`reset_to_tree`] would change: the files that differ between the index
/// and a tree, in the order of their paths.
///
/// * `repo`: the repository.
/// * `index`: its index.
/// * `tree`: the tree, or `None` for an empty one.
/// * `pathspec`: which files to look at.
///
/// Unmerged files and those with [`CE_INTENT_TO_ADD`] always differ. Fails with
/// [`io::ErrorKind::Unsupported`] for a sparse index.
#[maybe_async::maybe_async]
pub async fn staged_changes<O: ObjectStore, R: RefStore>(
    repo: &Repository<O, R>,
    index: &IndexState,
    tree: Option<&ObjectId>,
    pathspec: &Pathspec,
) -> io::Result<Vec<LocalChange>> {
    if index.is_sparse() {
        return Err(unsupported("a sparse index is not supported"));
    }
    let old = match tree {
        Some(tree) => tree_entries(repo, tree, pathspec).await?,
        None => BTreeMap::new(),
    };
    let mut files = AttrFiles::new(repo, index);
    let mut seen = Seen::default();
    let mut changes = BTreeMap::new();
    for entry in index.entries() {
        let kind = pathspec.matches_entry(entry, &mut files, &mut seen).await?;
        if kind.is_none() {
            continue;
        }
        let status = match old.get(&entry.name) {
            None => LocalStatus::Added,
            Some(old) if old.mode & S_IFMT != entry.mode & S_IFMT => LocalStatus::TypeChanged,
            Some(old) => {
                let is_same = (old.mode, old.oid) == (entry.mode, entry.oid);
                if is_same && entry.stage() == 0 && !entry.has(CE_INTENT_TO_ADD) {
                    continue;
                }
                LocalStatus::Modified
            }
        };
        changes.insert(entry.name.clone(), status);
    }
    for (name, entry) in &old {
        let kind = pathspec.matches_entry(entry, &mut files, &mut seen).await?;
        if kind.is_some() && index.name_is_other(name) {
            changes.insert(name.clone(), LocalStatus::Deleted);
        }
    }
    let changes = changes.into_iter();
    Ok(changes
        .map(|(path, status)| LocalChange { path, status })
        .collect())
}

/// The files of a tree and the trees in it, as entries of an index. Trees in
/// which nothing can match are left out, but not every entry matches.
#[maybe_async::maybe_async]
async fn tree_entries(
    repo: &impl IndexRepository,
    tree: &ObjectId,
    pathspec: &Pathspec,
) -> io::Result<BTreeMap<Vec<u8>, CacheEntry>> {
    let mut found = BTreeMap::new();
    let mut trees = vec![(Vec::new(), *tree)];
    while let Some((dir, oid)) = trees.pop() {
        let bad =
            |reason: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{oid}: {reason}"));
        let object = repo.read_object(&oid).await?;
        let (kind, data) = object.ok_or_else(|| bad("the tree is missing"))?;
        let entries = parse_tree(repo.hash_algo(), &data);
        let entries = entries.filter(|_| kind == ObjectType::Tree);
        for entry in entries.ok_or_else(|| bad("not a valid tree"))? {
            let mut path = [&dir[..], entry.name].concat();
            if !pathspec.could_match(&path) {
                continue;
            }
            if entry.is_tree() {
                path.push(b'/');
                trees.push((path, entry.oid));
                continue;
            }
            let protect = &repo.index_config().paths;
            let new = CacheEntry::new(entry.mode, entry.oid, &path, 0, protect);
            let invalid = || bad(&format!("invalid path '{}'", path.escape_ascii()));
            found.insert(path.clone(), new.ok_or_else(invalid)?);
        }
    }
    Ok(found)
}
