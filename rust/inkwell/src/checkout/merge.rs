//! What to do with each path: `twoway_merge` and `oneway_merge`. Files are only
//! looked at in `oneway_merge`.

use std::collections::{BTreeMap, HashSet};
use std::io;

use super::{LocalChanges, TreeSwitch};
use crate::hash::ObjectId;
use crate::object::parse_tree;
use crate::odb::ObjectType;
use crate::read_cache::{
    CE_SKIP_WORKTREE, CE_STAGEMASK, CE_UPTODATE, CacheEntry, IndexRepository, IndexState,
    MatchOptions, worktree_path,
};
use crate::statinfo::Stat;
use crate::tempfile::fs;

/// `CE_MATCH_IGNORE_VALID | CE_MATCH_IGNORE_SKIP_WORKTREE`: look at files even
/// if the user promised not to change them.
pub(super) const LOOK_AT_ALL: MatchOptions = MatchOptions {
    ignore_valid: true,
    ignore_skip_worktree: true,
    racy_is_dirty: false,
    ignore_missing: false,
};

/// What to do with a path. There is none for paths that stay as they are.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// `reject_merge`: a staged change is in the way.
    Reject,
    /// `deleted_entry` for a path that is not in the index: there must be no
    /// file.
    StayAbsent,
    /// `deleted_entry`: remove this entry.
    Remove(CacheEntry),
    /// `merged_entry`: write this entry in place of the old one.
    Write {
        new: CacheEntry,
        old: Option<CacheEntry>,
    },
    /// `CE_UPDATE` in `oneway_merge`: write this entry again, whatever its file
    /// contains.
    Rewrite(CacheEntry),
}

/// The entries of a path in the old and the new tree, if they differ.
type Pair = (Option<CacheEntry>, Option<CacheEntry>);

/// `same`
fn same(one: Option<&CacheEntry>, two: Option<&CacheEntry>) -> bool {
    one.map(|entry| (entry.mode, entry.oid)) == two.map(|entry| (entry.mode, entry.oid))
}

/// `merged_entry`: replace an entry.
fn replace(new: CacheEntry, old: &CacheEntry) -> Action {
    let flags = new.flags | old.flags & CE_SKIP_WORKTREE;
    Action::Write {
        new: CacheEntry { flags, ..new },
        old: Some(old.clone()),
    }
}

/// `twoway_merge`, for a path that is not unmerged. `None` to leave it.
///
/// * `current`: its entry in the index.
/// * `old`, `new`: its entries in the trees.
/// * `initial`: whether there was no index at all.
fn two_way(
    current: Option<&CacheEntry>,
    old: Option<CacheEntry>,
    new: Option<CacheEntry>,
    initial: bool,
) -> Option<Action> {
    let unchanged = same(old.as_ref(), new.as_ref());
    match (current, old, new) {
        (Some(_), _, new) if unchanged || new.is_some() && same(current, new.as_ref()) => None,
        (Some(current), old, new) if same(Some(current), old.as_ref()) => Some(match new {
            Some(new) => replace(new, current),
            None => Action::Remove(current.clone()),
        }),
        (Some(_), ..) => Some(Action::Reject),
        // Removing it was staged.
        (None, Some(_), Some(_)) if !initial => (!unchanged).then_some(Action::Reject),
        (None, _, Some(new)) => Some(Action::Write { new, old: None }),
        (None, _, None) => Some(Action::StayAbsent),
    }
}

impl TreeSwitch<'_> {
    /// `unpack_trees`: what to do, by path.
    #[maybe_async::maybe_async]
    pub(super) async fn actions(
        &self,
        repo: &impl IndexRepository,
        index: &IndexState,
    ) -> io::Result<BTreeMap<Vec<u8>, Action>> {
        if self.local_changes != LocalChanges::Keep {
            return self.one_way(repo, index).await;
        }
        if let Some(entry) = index.entries().iter().find(|entry| entry.stage() != 0) {
            let name = entry.name.escape_ascii();
            let message = format!("'{name}' is unmerged");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        let initial = index.is_unborn();
        // Without an index, files that are the same in both trees matter too.
        let pairs = differing_entries(repo, self.old, self.new, !initial).await?;
        let actions = pairs.into_iter().filter_map(|(path, (old, new))| {
            let current = index.name_pos(&path).ok();
            let current = current.map(|pos| &index.entries()[pos]);
            Some((path, two_way(current, old, new, initial)?))
        });
        Ok(actions.collect())
    }

    /// `oneway_merge` with `reset`
    #[maybe_async::maybe_async]
    async fn one_way(
        &self,
        repo: &impl IndexRepository,
        index: &IndexState,
    ) -> io::Result<BTreeMap<Vec<u8>, Action>> {
        let mut wanted = differing_entries(repo, None, self.new, false).await?;
        let mut actions = BTreeMap::new();
        let mut last: Option<&[u8]> = None;
        for current in index.entries() {
            if last == Some(&current.name) {
                // Another stage of the same path.
                continue;
            }
            last = Some(&current.name);
            let (path, new) = match wanted.remove_entry(&current.name) {
                Some((path, (_, new))) => (path, new),
                None => (current.name.clone(), None),
            };
            let is_same = same(Some(current), new.as_ref());
            let action = match new {
                None => Action::Remove(current.clone()),
                Some(_) if is_same => {
                    if !needs_update(repo, index, current).await {
                        continue;
                    }
                    let flags = current.flags & !CE_STAGEMASK;
                    Action::Rewrite(CacheEntry {
                        flags,
                        ..current.clone()
                    })
                }
                Some(new) => replace(new, current),
            };
            actions.insert(path, action);
        }
        let added = wanted.into_iter().filter_map(|(path, (_, new))| {
            let action = Action::Write {
                new: new?,
                old: None,
            };
            Some((path, action))
        });
        actions.extend(added);
        Ok(actions)
    }
}

/// The part of `oneway_merge` that looks at the file of an entry which is
/// already right: whether it has to be written again.
#[maybe_async::maybe_async]
async fn needs_update(repo: &impl IndexRepository, index: &IndexState, entry: &CacheEntry) -> bool {
    if entry.has(CE_UPTODATE | CE_SKIP_WORKTREE) {
        return false;
    }
    let path = worktree_path(repo.worktree(), &entry.name);
    match fs::symlink_metadata(&path).await {
        Ok(metadata) => {
            let stat = Stat::from(&metadata);
            index.match_stat(repo, entry, &stat, &LOOK_AT_ALL).await != 0
        }
        Err(_) => true,
    }
}

/// `traverse_trees`: the entries of two trees and the trees in them, by path.
///
/// * `old`, `new`: the trees, or `None` for an empty one.
/// * `prune`: leave out what is the same in both, without reading it.
#[maybe_async::maybe_async]
async fn differing_entries(
    repo: &impl IndexRepository,
    old: Option<ObjectId>,
    new: Option<ObjectId>,
    prune: bool,
) -> io::Result<BTreeMap<Vec<u8>, Pair>> {
    let mut found: BTreeMap<_, Pair> = BTreeMap::new();
    let mut trees = vec![(Vec::new(), old, new)];
    while let Some((dir, old, new)) = trees.pop() {
        if prune && old == new {
            continue;
        }
        let mut dirs: BTreeMap<Vec<u8>, [Option<ObjectId>; 2]> = BTreeMap::new();
        for (side, tree) in [old, new].into_iter().enumerate() {
            let Some(tree) = tree else { continue };
            let files = read_tree(repo, &dir, &tree, |path, oid| {
                dirs.entry(path).or_default()[side] = Some(oid);
            });
            for entry in files.await? {
                let pair = found.entry(entry.name.clone()).or_default();
                let place = if side == 0 { &mut pair.0 } else { &mut pair.1 };
                *place = Some(entry);
            }
        }
        trees.extend(dirs.into_iter().map(|(dir, [old, new])| (dir, old, new)));
    }
    if prune {
        found.retain(|_, (old, new)| !same(old.as_ref(), new.as_ref()));
    }
    Ok(found)
}

/// The files of a tree and the trees in it, by path.
#[maybe_async::maybe_async]
pub(super) async fn tree_files(
    repo: &impl IndexRepository,
    tree: &ObjectId,
) -> io::Result<BTreeMap<Vec<u8>, CacheEntry>> {
    let found = differing_entries(repo, None, Some(*tree), false).await?;
    let files = found.into_iter();
    Ok(files
        .filter_map(|(path, (_, new))| Some((path, new?)))
        .collect())
}

/// Read one tree. Returns its files, and gives the trees in it to `add_dir`,
/// with paths that end in `/`.
#[maybe_async::maybe_async]
async fn read_tree(
    repo: &impl IndexRepository,
    dir: &[u8],
    tree: &ObjectId,
    mut add_dir: impl FnMut(Vec<u8>, ObjectId),
) -> io::Result<Vec<CacheEntry>> {
    let bad = |reason: &str| {
        let message = format!("unable to read tree ({tree}): {reason}");
        io::Error::new(io::ErrorKind::InvalidData, message)
    };
    let object = repo.read_object(tree).await?;
    let (kind, data) = object.ok_or_else(|| bad("it is missing"))?;
    let entries = parse_tree(repo.hash_algo(), &data).filter(|_| kind == ObjectType::Tree);
    let entries = entries.ok_or_else(|| bad("it is not a valid tree"))?;
    // A name that is there twice could be a link and a directory, through which
    // files would be written elsewhere.
    let mut names = HashSet::new();
    let mut files = Vec::new();
    for entry in entries {
        if !names.insert(entry.name) {
            return Err(bad("it has two entries with the same name"));
        }
        let mut path = [dir, entry.name].concat();
        if entry.is_tree() {
            path.push(b'/');
            add_dir(path, entry.oid);
            continue;
        }
        let file = CacheEntry::new(entry.mode, entry.oid, &path, 0, &repo.index_config().paths);
        let invalid = || bad(&format!("invalid path '{}'", path.escape_ascii()));
        files.push(file.ok_or_else(invalid)?);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::HashAlgo;

    /// The cases of the table in `git-read-tree(1)`.
    #[test]
    fn two_way_merges_follow_the_table() {
        let entry = |name: u8| {
            let digits = [name; 20];
            let oid = ObjectId::from_raw(HashAlgo::Sha1, &digits).unwrap();
            CacheEntry::new(0o100644, oid, b"f", 0, &Default::default()).unwrap()
        };
        let parse = |letter: u8| (letter != b'-').then(|| entry(letter));
        for (case, expected) in [
            // The index, the old and the new tree.
            ("--a", "write"),
            ("-a-", "absent"),
            ("-aa", "keep"),
            ("-ab", "reject"),
            ("a--", "keep"),
            ("a-a", "keep"),
            ("a-b", "reject"),
            ("aa-", "remove"),
            ("ab-", "reject"),
            ("abb", "keep"),
            ("abc", "reject"),
            ("aba", "keep"),
            ("aab", "write"),
        ] {
            let [current, old, new] = case.as_bytes() else {
                unreachable!()
            };
            let action = two_way(parse(*current).as_ref(), parse(*old), parse(*new), false);
            let action = match action {
                None => "keep",
                Some(Action::Reject) => "reject",
                Some(Action::StayAbsent) => "absent",
                Some(Action::Remove(_)) => "remove",
                Some(Action::Write { .. } | Action::Rewrite(_)) => "write",
            };
            assert_eq!(action, expected, "{case}");
        }
        let action = two_way(None, Some(entry(1)), Some(entry(1)), true);
        assert!(matches!(action, Some(Action::Write { old: None, .. })));
    }
}
