//! `show_local_changes`: what still differs after a switch.

use std::collections::BTreeSet;
use std::io;

use super::merge::tree_files;
use crate::hash::ObjectId;
use crate::odb::ObjectStore;
use crate::parse::quote_c_style;
use crate::read_cache::{CE_UPTODATE, IndexState, LeadingDirs, MatchOptions};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::stage::existing_file;
use crate::statinfo::S_IFMT;

/// How a file differs from a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalStatus {
    /// It is not in the tree.
    Added,
    /// It is not in the index or not in the work tree.
    Deleted,
    /// It has other contents or another mode.
    Modified,
    /// It has another type.
    TypeChanged,
}

/// A file that differs from a tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalChange {
    /// Its path.
    pub path: Vec<u8>,
    /// How it differs.
    pub status: LocalStatus,
}

impl LocalChange {
    /// `diff_flush_raw` with `--name-status`: the line that git prints, without
    /// the line break.
    ///
    /// * `quote_path`: `core.quotePath`: write bytes that are not ASCII as
    ///   numbers.
    pub fn line(&self, quote_path: bool) -> Vec<u8> {
        let status: &[u8] = match self.status {
            LocalStatus::Added => b"A\t",
            LocalStatus::Deleted => b"D\t",
            LocalStatus::Modified => b"M\t",
            LocalStatus::TypeChanged => b"T\t",
        };
        [status, &quote_c_style(&self.path, quote_path)].concat()
    }
}

/// `run_diff_index`: how the index and the work tree together differ from a
/// tree, in the order of the paths.
///
/// * `repo`: the repository.
/// * `index`: its index, which has been refreshed.
/// * `tree`: the tree.
///
/// Changes inside submodules that are checked out are left out, as they cannot
/// be found yet.
#[maybe_async::maybe_async]
pub async fn local_changes<O: ObjectStore, R: RefStore>(
    repo: &Repository<O, R>,
    index: &IndexState,
    tree: &ObjectId,
) -> io::Result<Vec<LocalChange>> {
    let files = tree_files(repo, tree).await?;
    let options = MatchOptions::default();
    let mut dirs = LeadingDirs::default();
    let mut changes = Vec::new();
    for entry in index.entries() {
        let old = files.get(&entry.name);
        let is_same = old.is_some_and(|old| (old.mode, old.oid) == (entry.mode, entry.oid));
        if is_same && (entry.has(CE_UPTODATE) || entry.is_gitlink()) {
            continue;
        }
        let stat = existing_file(repo, entry, &mut dirs).await?;
        let status = match (old, stat) {
            (None, None) => continue,
            (None, Some(_)) => LocalStatus::Added,
            (Some(_), None) => LocalStatus::Deleted,
            (Some(old), Some(stat)) => {
                let is_dirty = index.match_stat(repo, entry, &stat, &options).await != 0;
                if is_same && !is_dirty {
                    continue;
                }
                let mode = if is_dirty { stat.mode } else { entry.mode };
                match old.mode & S_IFMT == mode & S_IFMT || entry.is_gitlink() {
                    true => LocalStatus::Modified,
                    false => LocalStatus::TypeChanged,
                }
            }
        };
        let path = entry.name.clone();
        changes.push(LocalChange { path, status });
    }
    let known: BTreeSet<_> = index.entries().iter().map(|entry| &entry.name).collect();
    let deleted = files.into_keys().filter(|path| !known.contains(path));
    changes.extend(deleted.map(|path| LocalChange {
        path,
        status: LocalStatus::Deleted,
    }));
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}
