//! Names with a path, `HEAD:src/main.rs` and `:2:src/main.rs`: the second
//! half of `object-name.c`, and `tree-walk.c`.

use std::io;

use super::{NameError, Names, ResolveOptions, Resolved};
use crate::hash::ObjectId;
use crate::lockfile::LockRepository;
use crate::object::parse_tree;
use crate::odb::{ObjectStore, ObjectType};
use crate::read_cache::{CacheEntry, IndexRepository, IndexState, ReadOptions, worktree_path};
use crate::refs::RefStore;
use crate::statinfo::S_IFDIR;
use crate::tempfile::fs;

/// `GET_TREE_ENTRY_FOLLOW_SYMLINKS_MAX_LINKS`.
const MAX_LINKS: usize = 40;

/// The mode and the object of an entry.
type Found = (u32, ObjectId);

#[maybe_async::maybe_async]
impl<O: ObjectStore, R: RefStore> Names<'_, O, R> {
    /// The object at a path in the index.
    ///
    /// * `name`: what comes after the first `:`.
    pub(super) async fn in_index(
        &mut self,
        name: &[u8],
        options: &ResolveOptions,
    ) -> Result<Resolved, NameError> {
        let (stage, path) = match name {
            [stage @ b'0'..=b'3', b':', path @ ..] => (u32::from(stage - b'0'), path),
            path => (0, path),
        };
        let path = relative_path(path, options)?.unwrap_or_else(|| path.to_vec());
        let index = match self.index.take() {
            Some(index) => index,
            None => {
                let file = self.repo.index_file();
                IndexState::read(self.algo(), file, &ReadOptions::default()).await?
            }
        };
        let index = self.index.insert(index);
        let entry = index.name_stage_pos(&path, stage).ok();
        let entry = entry.map(|pos| &index.entries()[pos]);
        let mut found = entry
            .filter(|entry| !entry.is_sparse_dir())
            .map(|entry| (entry.mode, entry.oid));
        let sparse = index.sparse_dir_of(&path).filter(|_| stage == 0);
        let sparse = sparse.map(|dir| (dir.oid, path[dir.name.len()..].to_vec()));
        if let Some((tree, rest)) = sparse.filter(|(_, rest)| !rest.is_empty()) {
            found = self.tree_entry(&tree, &rest).await?;
        }
        match found {
            Some((mode, oid)) => Ok(Resolved {
                oid,
                mode: Some(mode),
                path: Some(path),
            }),
            None => Err(self.explain_index_path(stage, path, options).await?),
        }
    }

    /// `diagnose_invalid_index_path`.
    async fn explain_index_path(
        &self,
        stage: u32,
        path: Vec<u8>,
        options: &ResolveOptions,
    ) -> Result<NameError, NameError> {
        let index = self.index.as_ref();
        let entry_at = |path: &[u8]| -> Option<&CacheEntry> {
            let index = index?;
            let pos = index.name_pos(path).unwrap_or_else(|pos| pos);
            let entry = index.entries().get(pos)?;
            (entry.name == path && !entry.is_sparse_dir()).then_some(entry)
        };
        let shown = path.escape_ascii();
        if let Some(entry) = entry_at(&path) {
            let start = format!(":{}:", entry.stage());
            return Ok(NameError::NoPath {
                reason: format!("path '{shown}' is in the index, but not at stage {stage}"),
                suggestion: Some([start.as_bytes(), &path].concat()),
                path,
            });
        }
        let full = [&prefix(options), path.as_slice()].concat();
        if let Some(entry) = entry_at(&full) {
            let start = format!(":{}:", entry.stage());
            let full_shown = full.escape_ascii();
            return Ok(NameError::NoPath {
                reason: format!("path '{full_shown}' is in the index, but not '{shown}'"),
                suggestion: Some([start.as_bytes(), &full].concat()),
                path,
            });
        }
        let reason = if self.is_on_disk(&path).await? {
            format!("path '{shown}' exists on disk, but not in the index")
        } else {
            format!("path '{shown}' does not exist (neither on disk nor in the index)")
        };
        Ok(NameError::NoPath {
            reason,
            suggestion: None,
            path,
        })
    }

    /// `repo_file_exists`.
    async fn is_on_disk(&self, path: &[u8]) -> io::Result<bool> {
        let path = worktree_path(self.repo.worktree(), path);
        match fs::symlink_metadata(&path).await {
            Ok(_) => Ok(true),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound) => Ok(false),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotADirectory) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The object at a path in a tree.
    ///
    /// * `revision`: the name of the tree, for messages.
    /// * `tree`: the tree, or something that leads to one.
    /// * `path`: what comes after the `:`.
    pub(super) async fn in_tree(
        &mut self,
        revision: &[u8],
        tree: &ObjectId,
        path: &[u8],
        options: &ResolveOptions,
    ) -> Result<Resolved, NameError> {
        let path = relative_path(path, options)?.unwrap_or_else(|| path.to_vec());
        let found = if options.follow_symlinks {
            self.follow_symlinks(tree, &path).await?
        } else {
            self.tree_entry(tree, &path).await?
        };
        if let Some((mode, oid)) = found {
            return Ok(Resolved {
                oid,
                mode: Some(mode),
                path: Some(path),
            });
        }

        // `diagnose_invalid_oid_path`
        let (shown, revision_shown) = (path.escape_ascii(), revision.escape_ascii());
        let full = [&prefix(options), path.as_slice()].concat();
        let (mut reason, mut suggestion) = (None, None);
        if self.is_on_disk(&path).await? {
            reason = Some(format!(
                "path '{shown}' exists on disk, but not in '{revision_shown}'"
            ));
        } else if self.tree_entry(tree, &full).await?.is_some() {
            let full_shown = full.escape_ascii();
            reason = Some(format!("path '{full_shown}' exists, but not '{shown}'"));
            suggestion = Some([revision, b":", &full].concat());
        }
        let reason = reason
            .unwrap_or_else(|| format!("path '{shown}' does not exist in '{revision_shown}'"));
        Err(NameError::NoPath {
            reason,
            suggestion,
            path,
        })
    }

    /// `odb_read_object_peeled`: the ID and contents of a tree. `None` if
    /// there is no tree.
    async fn read_tree(
        &mut self,
        oid: &ObjectId,
    ) -> Result<Option<(ObjectId, Vec<u8>)>, NameError> {
        let root = match self.peel(oid, Some(ObjectType::Tree)).await {
            Err(NameError::NotFound { .. } | NameError::WrongType { .. }) => return Ok(None),
            root => root?,
        };
        let tree = self.repo.objects().read_object(&root).await?;
        Ok(tree.map(|(_, data)| (root, data)))
    }

    /// `find_tree_entry`: an entry of a tree, by its name.
    fn entry(&self, tree: &(ObjectId, Vec<u8>), name: &[u8]) -> io::Result<Option<Found>> {
        let (oid, data) = tree;
        let entries = parse_tree(self.algo(), data).ok_or_else(|| {
            let message = format!("bad tree object {oid}");
            io::Error::new(io::ErrorKind::InvalidData, message)
        })?;
        let found = entries.into_iter().find(|entry| entry.name == name);
        Ok(found.map(|entry| (entry.mode, entry.oid)))
    }

    /// `get_tree_entry`: the entry at a path. An empty path is the tree
    /// itself.
    async fn tree_entry(
        &mut self,
        tree: &ObjectId,
        path: &[u8],
    ) -> Result<Option<Found>, NameError> {
        let mut rest = path;
        let Some(mut current) = self.read_tree(tree).await? else {
            return Ok(None);
        };
        loop {
            if rest.is_empty() {
                return Ok(Some((S_IFDIR, current.0)));
            }
            let (first, below) = split_path(rest);
            let found = self.entry(&current, first)?;
            let Some((mode, oid)) = found else {
                return Ok(None);
            };
            let Some(below) = below else {
                return Ok(found);
            };
            if !is_dir(mode) {
                return Ok(None);
            }
            let Some(next) = self.read_tree(&oid).await? else {
                return Ok(None);
            };
            (current, rest) = (next, below);
        }
    }

    /// `get_tree_entry_follow_symlinks`. `None` if the path does not exist
    /// and no link was followed.
    async fn follow_symlinks(
        &mut self,
        tree: &ObjectId,
        path: &[u8],
    ) -> Result<Option<Found>, NameError> {
        let whole = || path.to_vec();
        let mut rest = path.to_vec();
        let Some(root) = self.read_tree(tree).await? else {
            return Ok(None);
        };
        let mut parents = vec![root];
        let mut links = 0;
        loop {
            let slashes = rest.iter().take_while(|&&byte| byte == b'/').count();
            rest.drain(..slashes);
            let Some(current) = parents.last() else {
                return Ok(None);
            };
            if rest.is_empty() {
                return Ok(Some((S_IFDIR, current.0)));
            }
            let (first, below) = split_path(&rest);
            if first == b".." {
                if parents.len() == 1 {
                    return Err(NameError::SymlinkLeavesTree {
                        path: whole(),
                        target: rest,
                    });
                }
                rest = below.unwrap_or_default().to_vec();
                parents.pop();
                continue;
            }
            let found = self.entry(current, first)?;
            let missing = || match links {
                0 => Ok(None),
                _ => Err(NameError::DanglingSymlink { path: whole() }),
            };
            let Some((mode, oid)) = found else {
                return missing();
            };
            let kind = crate::object::TreeEntry {
                mode,
                name: first,
                oid,
            };
            if kind.is_symlink() {
                links += 1;
                if links > MAX_LINKS {
                    return Err(NameError::SymlinkLoop { path: whole() });
                }
                let link = self.repo.objects().read_object(&oid).await?;
                let Some((_, target)) = link else {
                    return Err(NameError::DanglingSymlink { path: whole() });
                };
                if target.starts_with(b"/") {
                    return Err(NameError::SymlinkLeavesTree {
                        path: whole(),
                        target,
                    });
                }
                rest = match below {
                    Some(below) => [&target, b"/".as_slice(), below].concat(),
                    None => target,
                };
                continue;
            }
            match below {
                None if kind.is_tree() || kind.is_file() => return Ok(found),
                Some(below) if kind.is_tree() => {
                    let below = below.to_vec();
                    let Some(next) = self.read_tree(&oid).await? else {
                        return missing();
                    };
                    parents.push(next);
                    rest = below;
                }
                Some(_) if kind.is_file() => {
                    return Err(NameError::NotDirectory { path: whole() });
                }
                // A submodule.
                _ => return missing(),
            }
        }
    }
}

fn is_dir(mode: u32) -> bool {
    mode & crate::statinfo::S_IFMT == S_IFDIR
}

/// The first part of a path, and the rest if there is a `/`.
fn split_path(path: &[u8]) -> (&[u8], Option<&[u8]>) {
    match path.iter().position(|&byte| byte == b'/') {
        Some(slash) => (&path[..slash], Some(&path[slash + 1..])),
        None => (path, None),
    }
}

/// The current directory with a `/` at the end, unless it is the top.
fn prefix(options: &ResolveOptions) -> Vec<u8> {
    let mut prefix = options.prefix.clone().unwrap_or_default();
    if !prefix.is_empty() && !prefix.ends_with(b"/") {
        prefix.push(b'/');
    }
    prefix
}

/// `resolve_relative_path`: the path from the top of the work tree, if
/// `path` starts with `./` or `../`.
fn relative_path(path: &[u8], options: &ResolveOptions) -> Result<Option<Vec<u8>>, NameError> {
    if !path.starts_with(b"./") && !path.starts_with(b"../") {
        return Ok(None);
    }
    let outside = |reason| NameError::OutsideWorktree {
        path: path.to_vec(),
        reason,
    };
    if options.prefix.is_none() {
        return Err(outside(
            "relative path syntax can't be used outside working tree",
        ));
    }
    let full = [&prefix(options), path].concat();
    normalize(&full)
        .map(Some)
        .ok_or_else(|| outside("the path is outside the repository"))
}

/// `normalize_path_copy`: a relative path without `.`, `..` and extra
/// slashes. `None` if it leads above its start.
fn normalize(path: &[u8]) -> Option<Vec<u8>> {
    let mut parts: Vec<&[u8]> = Vec::new();
    let mut is_dir = false;
    for part in path.split(|&byte| byte == b'/') {
        is_dir = matches!(part, b"" | b"." | b"..");
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if is_dir && !parts.is_empty() {
        parts.push(b"");
    }
    Some(parts.join(&b'/'))
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn paths_are_normalized() {
        for (path, expected) in [
            ("a/./b", Some("a/b")),
            ("a//b/", Some("a/b/")),
            ("a/../b", Some("b")),
            ("a/b/..", Some("a/")),
            ("./.", Some("")),
            ("a/..", Some("")),
            ("a/../..", None),
        ] {
            let normalized = normalize(path.as_bytes());
            assert_eq!(normalized.as_deref(), expected.map(str::as_bytes), "{path}");
        }
    }
}
