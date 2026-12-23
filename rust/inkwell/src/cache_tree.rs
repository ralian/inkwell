//! The cache tree, from git's `cache-tree.c` and `cache-tree.h`: which
//! tree object each directory of the index corresponds to.
//!
//! Git keeps it in the index's `TREE` extension. A directory whose entries
//! have not changed since its tree was written has a valid node, so
//! writing the index as a tree ([`IndexState::update_cache_tree`]) only has
//! to write the directories that changed, and comparing the index with a
//! tree can skip the ones that did not. Changing an entry invalidates the
//! nodes of all directories above it.
//!
//! Objects are read and written through an
//! [`ObjectStore`]. `plan/cache-tree.md` maps
//! git's functions to this API.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::Path;

use crate::hash::{HashAlgo, ObjectId};
use crate::lockfile::{LockFile, LockOptions};
use crate::odb::{ObjectStore, ObjectType, hash_object};
use crate::read_cache::{
    CACHE_TREE_CHANGED, CE_INTENT_TO_ADD, CE_REMOVE, CE_SKIP_WORKTREE, CE_STAGEMASK, CacheEntry,
    IndexRepository, IndexState, ReadOptions, WriteOptions,
};
use crate::statinfo::{S_IFDIR, S_IFGITLINK, S_IFMT};

/// Deepest nesting [`CacheTree::parse`] accepts, so that a corrupt index
/// cannot exhaust the stack.
const MAX_DEPTH: usize = 1024;

/// Unmerged paths or conflicts listed in an error message.
const MAX_LISTED: usize = 10;

/// Calls an `async fn` from itself, which needs a box in the `async` build
/// and nothing in the `sync` one.
#[cfg(feature = "sync")]
macro_rules! recurse {
    ($call:expr) => {
        $call
    };
}
#[cfg(not(feature = "sync"))]
macro_rules! recurse {
    ($call:expr) => {
        Box::pin($call).await
    };
}

/// `struct cache_tree`: the tree object of one directory of the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheTree {
    entry_count: Option<u32>,
    oid: ObjectId,
    /// Sorted by [`subtree_name_cmp`].
    subtrees: Vec<Subtree>,
}

/// `struct cache_tree_sub`: a named subdirectory.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Subtree {
    name: Vec<u8>,
    tree: CacheTree,
}

/// `subtree_name_cmp`: shorter names first, then by bytes.
fn subtree_name_cmp(a: &[u8], b: &[u8]) -> Ordering {
    (a.len(), a).cmp(&(b.len(), b))
}

impl CacheTree {
    /// `cache_tree`: an invalid node without subdirectories.
    ///
    /// * `algo`: the repository's hash algorithm.
    pub fn new(algo: HashAlgo) -> Self {
        Self {
            entry_count: None,
            oid: algo.null_oid(),
            subtrees: Vec::new(),
        }
    }

    /// `entry_count`: how many index entries this directory covers, or
    /// `None` if the node is invalid, which git stores as a negative count.
    pub fn entry_count(&self) -> Option<u32> {
        self.entry_count
    }

    /// The directory's tree object, if the node is valid.
    pub fn oid(&self) -> Option<&ObjectId> {
        self.entry_count.map(|_| &self.oid)
    }

    /// The subdirectories and their names, in the order they are stored.
    pub fn subtrees(&self) -> impl Iterator<Item = (&[u8], &CacheTree)> {
        self.subtrees
            .iter()
            .map(|sub| (sub.name.as_slice(), &sub.tree))
    }

    /// `cache_tree_subtree_pos`.
    fn subtree_pos(&self, name: &[u8]) -> Result<usize, usize> {
        self.subtrees
            .binary_search_by(|sub| subtree_name_cmp(&sub.name, name))
    }

    /// `cache_tree_find`: the node of the directory `path`.
    ///
    /// * `path`: relative to this node; empty for the node itself.
    ///   Repeated and trailing slashes are ignored.
    pub fn find(&self, path: &[u8]) -> Option<&Self> {
        path.split(|&c| c == b'/')
            .filter(|name| !name.is_empty())
            .try_fold(self, |tree, name| {
                let pos = tree.subtree_pos(name).ok()?;
                Some(&tree.subtrees[pos].tree)
            })
    }

    /// `do_invalidate_path`: mark this node and those of the directories
    /// above `path` as invalid. If `path` itself is a directory here, drop
    /// it.
    ///
    /// * `path`: relative to this node.
    pub fn invalidate(&mut self, path: &[u8]) {
        let mut tree = self;
        let mut rest = path;
        loop {
            tree.entry_count = None;
            let slash = rest.iter().position(|&c| c == b'/');
            let pos = tree.subtree_pos(&rest[..slash.unwrap_or(rest.len())]);
            match (slash, pos) {
                (Some(slash), Ok(pos)) => {
                    rest = &rest[slash + 1..];
                    tree = &mut tree.subtrees[pos].tree;
                }
                (None, Ok(pos)) => {
                    tree.subtrees.remove(pos);
                    return;
                }
                (_, Err(_)) => return,
            }
        }
    }

    /// `cache_tree_matches_traversal`: if the directory `name` in `base`
    /// is known to be the tree `oid`, how many index entries it covers.
    ///
    /// * `base`: the directory being walked, relative to this node.
    /// * `name`: an entry of the tree being walked.
    /// * `oid`: the object of that entry.
    ///
    /// Git takes the directory as a `struct traverse_info`.
    pub fn matches_traversal(&self, base: &[u8], name: &[u8], oid: &ObjectId) -> Option<u32> {
        let tree = self.find(base)?.find(name)?;
        tree.entry_count
            .filter(|&count| count > 0 && tree.oid == *oid)
    }

    /// `cache_tree_write`: the contents of the `TREE` extension.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_one(b"", &mut out);
        out
    }

    /// `write_one`: the name, NUL, `<entries> <subtrees>` and a newline,
    /// the raw object ID if the node is valid, then the subdirectories.
    fn write_one(&self, name: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(name);
        let count = self.entry_count.map_or(-1, i64::from);
        out.extend_from_slice(format!("\0{count} {}\n", self.subtrees.len()).as_bytes());
        if self.entry_count.is_some() {
            out.extend_from_slice(self.oid.as_bytes());
        }
        self.subtrees
            .iter()
            .for_each(|sub| sub.tree.write_one(&sub.name, out));
    }

    /// `cache_tree_read`: parse the contents of the `TREE` extension.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `data`: the contents.
    ///
    /// `None` if they are malformed. The index is then used without a cache
    /// tree, as it is only an optimization.
    pub fn parse(algo: HashAlgo, data: &[u8]) -> Option<Self> {
        let mut rest = data;
        let (name, tree) = Self::read_one(algo, &mut rest, 0)?;
        name.is_empty().then_some(tree)
    }

    /// `read_one`: a node and its name.
    fn read_one<'a>(algo: HashAlgo, rest: &mut &'a [u8], depth: usize) -> Option<(&'a [u8], Self)> {
        if depth > MAX_DEPTH {
            return None;
        }
        let name = take_until(rest, 0)?;
        let entry_count = parse_int(take_until(rest, b' ')?)?;
        let subtree_nr = parse_int(take_until(rest, b'\n')?)?;
        let mut tree = Self::new(algo);
        tree.entry_count = u32::try_from(entry_count).ok();
        if tree.entry_count.is_some() {
            tree.oid = ObjectId::from_raw(algo, rest)?;
            *rest = &rest[algo.rawsz()..];
        }
        for _ in 0..u32::try_from(subtree_nr).ok()? {
            let (name, subtree) = Self::read_one(algo, rest, depth + 1)?;
            let pos = tree.subtree_pos(name).err()?;
            tree.subtrees.insert(
                pos,
                Subtree {
                    name: name.to_vec(),
                    tree: subtree,
                },
            );
        }
        Some((name, tree))
    }

    fn set_subtrees(&mut self, mut subtrees: Vec<Subtree>) {
        subtrees.sort_by(|a, b| subtree_name_cmp(&a.name, &b.name));
        self.subtrees = subtrees;
    }
}

/// The bytes before the next `end`, which is skipped.
fn take_until<'a>(rest: &mut &'a [u8], end: u8) -> Option<&'a [u8]> {
    let pos = rest.iter().position(|&c| c == end)?;
    let head = &rest[..pos];
    *rest = &rest[pos + 1..];
    Some(head)
}

/// `parse_int`: decimal digits after any number of minus signs.
fn parse_int(text: &[u8]) -> Option<i32> {
    let signs = text.iter().take_while(|&&c| c == b'-').count();
    let value = text[signs..].iter().try_fold(0i32, |value, c| {
        let digit = c.is_ascii_digit().then(|| i32::from(c - b'0'))?;
        value.checked_mul(10)?.checked_add(digit)
    })?;
    let valid = !text.is_empty();
    valid.then_some(if signs % 2 == 1 { -value } else { value })
}

/// The `WRITE_TREE_*` flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteTreeOptions {
    /// `WRITE_TREE_MISSING_OK`: do not check that the entries' objects
    /// exist.
    pub missing_ok: bool,
    /// `WRITE_TREE_IGNORE_CACHE_TREE`: start from nothing. Only for
    /// [`IndexState::write_tree`].
    pub ignore_cache_tree: bool,
    /// What to do with the trees.
    pub mode: WriteTreeMode,
}

/// The `WRITE_TREE_*` flags that exclude each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WriteTreeMode {
    /// Store them.
    #[default]
    Write,
    /// `WRITE_TREE_DRY_RUN`: only compute their IDs. As in git, a new tree
    /// in a subdirectory then counts as missing, so this needs
    /// [`WriteTreeOptions::missing_ok`] unless only the top changed.
    DryRun,
    /// `WRITE_TREE_REPAIR`: use those that are already stored, and leave
    /// the other directories invalid.
    Repair,
}

/// Why the index could not be written as a tree.
#[derive(Debug)]
pub enum WriteTreeError {
    /// `WRITE_TREE_UNREADABLE_INDEX`.
    UnreadableIndex(io::Error),
    /// These entries are unmerged.
    Unmerged(Vec<(Vec<u8>, ObjectId)>),
    /// The first path of each pair is a file, but the second is below it.
    Conflicts(Vec<(Vec<u8>, Vec<u8>)>),
    /// An entry or a subdirectory points to an object that does not exist.
    InvalidObject {
        /// The entry's mode.
        mode: u32,
        /// The missing object.
        oid: ObjectId,
        /// The path of the entry or subdirectory.
        path: Vec<u8>,
    },
    /// The entry at this path is not a sparse directory, but ends in `/`.
    EmptySubtree(Vec<u8>),
    /// `WRITE_TREE_PREFIX_ERROR`: this directory is not in the index.
    Prefix(Vec<u8>),
    /// The object store failed.
    Store(io::Error),
}

impl fmt::Display for WriteTreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = String::from_utf8_lossy;
        let list = |f: &mut fmt::Formatter<'_>, lines: &mut dyn Iterator<Item = String>| {
            let listed: Vec<_> = lines.take(MAX_LISTED + 1).collect();
            let more = (listed.len() > MAX_LISTED).then(|| "...".to_owned());
            let shown: Vec<_> = listed.into_iter().take(MAX_LISTED).chain(more).collect();
            f.write_str(&shown.join("\n"))
        };
        match self {
            Self::UnreadableIndex(e) => write!(f, "error reading the index: {e}"),
            Self::Unmerged(entries) => list(
                f,
                &mut entries
                    .iter()
                    .map(|(path, oid)| format!("{}: unmerged ({oid})", text(path))),
            ),
            Self::Conflicts(pairs) => list(
                f,
                &mut pairs
                    .iter()
                    .map(|(a, b)| format!("You have both {} and {}", text(a), text(b))),
            ),
            Self::InvalidObject { mode, oid, path } => {
                write!(f, "invalid object {mode:06o} {oid} for '{}'", text(path))
            }
            Self::EmptySubtree(path) => write!(
                f,
                "index cache-tree records empty sub-tree at '{}'",
                text(path)
            ),
            Self::Prefix(path) => write!(f, "prefix {} not found", text(path)),
            Self::Store(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for WriteTreeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::UnreadableIndex(e) | Self::Store(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for WriteTreeError {
    fn from(error: io::Error) -> Self {
        Self::Store(error)
    }
}

/// A cache tree that does not describe the index it belongs to, with git's
/// message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheTreeMismatch(String);

impl fmt::Display for CacheTreeMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CacheTreeMismatch {}

/// Appends one entry of a tree object.
fn push_tree_entry(out: &mut Vec<u8>, mode: u32, name: &[u8], oid: &ObjectId) {
    out.extend_from_slice(format!("{mode:o} ").as_bytes());
    out.extend_from_slice(name);
    out.push(0);
    out.extend_from_slice(oid.as_bytes());
}

/// The entries of a tree object: mode, name and object ID.
fn parse_tree(algo: HashAlgo, data: &[u8]) -> Option<Vec<(u32, &[u8], ObjectId)>> {
    let mut rest = data;
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let mode = std::str::from_utf8(take_until(&mut rest, b' ')?).ok()?;
        let mode = u32::from_str_radix(mode, 8).ok()?;
        let name = take_until(&mut rest, 0)?;
        let oid = ObjectId::from_raw(algo, rest)?;
        rest = &rest[algo.rawsz()..];
        entries.push((mode, name, oid));
    }
    Some(entries)
}

/// The entries at the start of `entries` that are below `base`, each with
/// its name relative to `base`.
fn below<'a>(
    entries: &'a [CacheEntry],
    base: &'a [u8],
) -> impl Iterator<Item = (&'a CacheEntry, &'a [u8])> {
    entries.iter().map_while(move |ce| {
        let name = ce.name.strip_prefix(base)?;
        (!name.is_empty()).then_some((ce, name))
    })
}

/// What `update_one` did with a directory: `entries` index entries belong
/// to it, of which `skipped` will not be written.
#[derive(Clone, Copy)]
struct Covered {
    entries: usize,
    skipped: usize,
}

/// `update_one`: make `tree` describe the entries at the start of
/// `entries` that are below `base`, writing the trees that are missing.
#[maybe_async::maybe_async]
async fn update_one<S: ObjectStore>(
    store: &S,
    tree: &mut CacheTree,
    entries: &[CacheEntry],
    base: &[u8],
    options: &WriteTreeOptions,
) -> Result<Covered, WriteTreeError> {
    let sparse_dir = entries
        .first()
        .filter(|ce| ce.is_sparse_dir() && ce.name == base);
    if let Some(entry) = sparse_dir {
        tree.entry_count = Some(1);
        tree.oid = entry.oid;
        return Ok(Covered {
            entries: 1,
            skipped: 0,
        });
    }
    if let Some(count) = tree.entry_count
        && store.has_object(&tree.oid).await?
    {
        return Ok(Covered {
            entries: count as usize,
            skipped: 0,
        });
    }

    // If anything below fails, this node is left invalid and without the
    // subdirectories it had.
    tree.entry_count = None;
    let mut old: HashMap<_, _> = std::mem::take(&mut tree.subtrees)
        .into_iter()
        .map(|sub| (sub.name, sub.tree))
        .collect();
    let mut subtrees = Vec::new();
    let mut buffer = Vec::new();
    let mut covered = Covered {
        entries: 0,
        skipped: 0,
    };
    let mut complete = true;

    while let Some((entry, name)) = below(&entries[covered.entries..], base).next() {
        let Some(slash) = name.iter().position(|&c| c == b'/') else {
            covered.entries += 1;
            check_object(store, entry, entry.mode, &entry.oid, &entry.name, options).await?;
            if entry.has(CE_REMOVE) {
                covered.skipped += 1;
            } else if entry.has(CE_INTENT_TO_ADD) {
                complete = false;
            } else {
                push_tree_entry(&mut buffer, entry.mode, name, &entry.oid);
            }
            continue;
        };
        let name = &name[..slash];
        let sub_base = &entry.name[..base.len() + slash + 1];
        let mut subtree = old
            .remove(name)
            .unwrap_or_else(|| CacheTree::new(store.hash_algo()));
        let sub_covered = recurse!(update_one(
            store,
            &mut subtree,
            &entries[covered.entries..],
            sub_base,
            options,
        ))?;
        if sub_covered.entries == 0 {
            return Err(WriteTreeError::EmptySubtree(sub_base.to_vec()));
        }
        covered.entries += sub_covered.entries;
        covered.skipped += sub_covered.skipped;

        let path = &sub_base[..sub_base.len() - 1];
        check_object(store, entry, S_IFDIR, &subtree.oid, path, options).await?;
        let incomplete = subtree.entry_count.is_none();
        complete &= !incomplete;
        let only_intended =
            incomplete && subtree.oid == hash_object(store.hash_algo(), ObjectType::Tree, b"");
        if entry.has(CE_REMOVE) {
            // Git looks at the first entry of the directory here.
            covered.skipped += 1;
        } else if !only_intended {
            push_tree_entry(&mut buffer, S_IFDIR, name, &subtree.oid);
        }
        subtrees.push(Subtree {
            name: name.to_vec(),
            tree: subtree,
        });
    }
    tree.set_subtrees(subtrees);

    let hashed = || hash_object(store.hash_algo(), ObjectType::Tree, &buffer);
    match options.mode {
        WriteTreeMode::Write => tree.oid = store.write_object(ObjectType::Tree, &buffer).await?,
        WriteTreeMode::DryRun => tree.oid = hashed(),
        WriteTreeMode::Repair => {
            let oid = hashed();
            if store.has_object(&oid).await? {
                tree.oid = oid;
            } else {
                complete = false;
            }
        }
    }
    let count = covered.entries.saturating_sub(covered.skipped);
    tree.entry_count = u32::try_from(count).ok().filter(|_| complete);
    Ok(covered)
}

/// The check in `update_one` that an object a tree will point to exists.
#[maybe_async::maybe_async]
async fn check_object<S: ObjectStore>(
    store: &S,
    entry: &CacheEntry,
    mode: u32,
    oid: &ObjectId,
    path: &[u8],
    options: &WriteTreeOptions,
) -> Result<(), WriteTreeError> {
    let missing_ok = mode == S_IFGITLINK
        || options.missing_ok
        || store.has_promisor_remote() && entry.has(CE_SKIP_WORKTREE);
    if !oid.is_null() && (missing_ok || store.has_object(oid).await?) {
        return Ok(());
    }
    Err(WriteTreeError::InvalidObject {
        mode,
        oid: *oid,
        path: path.to_vec(),
    })
}

/// `cache_tree_fully_valid_recursive`.
#[maybe_async::maybe_async]
async fn fully_valid<S: ObjectStore>(store: &S, tree: &CacheTree) -> io::Result<bool> {
    if tree.entry_count.is_none() || !store.has_object(&tree.oid).await? {
        return Ok(false);
    }
    for sub in &tree.subtrees {
        if !recurse!(fully_valid(store, &sub.tree))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `prime_cache_tree_rec`: the cache tree of the tree object `oid`.
#[maybe_async::maybe_async]
async fn prime_one<S: ObjectStore>(
    store: &S,
    index: &IndexState,
    oid: &ObjectId,
    path: &[u8],
) -> io::Result<CacheTree> {
    let algo = store.hash_algo();
    let bad_tree = || io::Error::new(io::ErrorKind::InvalidData, format!("bad tree object {oid}"));
    let data = match store.read_object(oid).await? {
        Some((ObjectType::Tree, data)) => data,
        _ => return Err(bad_tree()),
    };
    let mut count = 0u32;
    let mut subtrees = Vec::new();
    for (mode, name, oid) in parse_tree(algo, &data).ok_or_else(bad_tree)? {
        if mode & S_IFMT != S_IFDIR {
            count += 1;
            continue;
        }
        let sub_path = [path, name, b"/"].concat();
        let tree = if index.sparse && index.name_pos(&sub_path).is_ok() {
            CacheTree {
                entry_count: Some(1),
                oid,
                subtrees: Vec::new(),
            }
        } else {
            recurse!(prime_one(store, index, &oid, &sub_path))?
        };
        count += tree.entry_count.unwrap_or(0);
        subtrees.push(Subtree {
            name: name.to_vec(),
            tree,
        });
    }
    let mut tree = CacheTree {
        entry_count: Some(count),
        oid: *oid,
        subtrees: Vec::new(),
    };
    tree.set_subtrees(subtrees);
    Ok(tree)
}

#[maybe_async::maybe_async]
impl IndexState {
    /// `cache_tree_fully_valid`: whether the cache tree covers the whole
    /// index and all its trees are stored.
    ///
    /// * `store`: the object store.
    pub async fn cache_tree_fully_valid<S: ObjectStore>(&self, store: &S) -> io::Result<bool> {
        match &self.cache_tree {
            Some(tree) => fully_valid(store, tree).await,
            None => Ok(false),
        }
    }

    /// `cache_tree_update`: bring the cache tree up to date, writing a tree
    /// object for every directory that changed.
    ///
    /// * `store`: the object store. Git wraps the writes in one
    ///   transaction and, in a partial clone, fetches all missing objects
    ///   at once beforehand; both are up to the store.
    /// * `options`: which objects may be missing and what to write.
    ///
    /// Fails if the index is unmerged or a path is both a file and a
    /// directory. Afterwards the cache tree is still incomplete if some
    /// entries are only intended to be added.
    pub async fn update_cache_tree<S: ObjectStore>(
        &mut self,
        store: &S,
        options: &WriteTreeOptions,
    ) -> Result<(), WriteTreeError> {
        self.check_mergeable()?;
        let mut tree = self
            .cache_tree
            .take()
            .unwrap_or_else(|| CacheTree::new(store.hash_algo()));
        let updated = update_one(store, &mut tree, &self.entries, b"", options).await;
        self.cache_tree = Some(tree);
        updated?;
        self.changes |= CACHE_TREE_CHANGED;
        Ok(())
    }

    /// `write_in_core_index_as_tree`: write the index as a tree object.
    ///
    /// * `store`: the object store.
    /// * `options`: see [`IndexState::update_cache_tree`].
    /// * `prefix`: return the tree of this directory instead of the top.
    pub async fn write_tree<S: ObjectStore>(
        &mut self,
        store: &S,
        options: &WriteTreeOptions,
        prefix: Option<&[u8]>,
    ) -> Result<ObjectId, WriteTreeError> {
        if options.ignore_cache_tree {
            self.cache_tree = None;
        }
        let valid = self.cache_tree_fully_valid(store).await?;
        self.write_tree_unless(valid, store, options, prefix).await
    }

    /// `write_index_as_tree_internal`: skip the update if the cache tree is
    /// known to be `valid`.
    async fn write_tree_unless<S: ObjectStore>(
        &mut self,
        valid: bool,
        store: &S,
        options: &WriteTreeOptions,
        prefix: Option<&[u8]>,
    ) -> Result<ObjectId, WriteTreeError> {
        if !valid {
            self.update_cache_tree(store, options).await?;
        }
        let prefix = prefix.unwrap_or_default();
        self.cache_tree
            .as_ref()
            .and_then(|tree| tree.find(prefix))
            .map(|tree| tree.oid)
            .ok_or_else(|| WriteTreeError::Prefix(prefix.to_vec()))
    }

    /// `prime_cache_tree`: replace the cache tree by one read from a tree
    /// object that the index is known to match.
    ///
    /// * `store`: the object store.
    /// * `tree`: the tree object.
    ///
    /// If a tree cannot be read, the cache tree stays as it was.
    pub async fn prime_cache_tree<S: ObjectStore>(
        &mut self,
        store: &S,
        tree: &ObjectId,
    ) -> io::Result<()> {
        self.cache_tree = Some(prime_one(store, self, tree, b"").await?);
        self.changes |= CACHE_TREE_CHANGED;
        Ok(())
    }
}

impl IndexState {
    /// `verify_cache`: check that the index can be written as a tree.
    fn check_mergeable(&self) -> Result<(), WriteTreeError> {
        let unmerged: Vec<_> = self
            .entries
            .iter()
            .filter(|ce| ce.stage() != 0)
            .map(|ce| (ce.name.clone(), ce.oid))
            .collect();
        if !unmerged.is_empty() {
            return Err(WriteTreeError::Unmerged(unmerged));
        }
        let conflicts: Vec<_> = self
            .entries
            .windows(2)
            .filter_map(|pair| {
                let below = self.find_df_conflict(&pair[0].name, &pair[1].name)?;
                Some((pair[0].name.clone(), below.to_vec()))
            })
            .collect();
        if !conflicts.is_empty() {
            return Err(WriteTreeError::Conflicts(conflicts));
        }
        Ok(())
    }

    /// `find_df_conflict`: an entry below `name`, given the name after it.
    ///
    /// Names such as `name-x` can sort between `name` and `name/x`, so an
    /// entry that extends `name` with a byte before `/` means searching.
    fn find_df_conflict<'a>(&'a self, name: &[u8], next: &'a [u8]) -> Option<&'a [u8]> {
        match next.strip_prefix(name)?.first()? {
            b'/' => Some(next),
            c if *c > b'/' => None,
            _ => {
                let dir = [name, b"/"].concat();
                let pos = self.name_pos(&dir).unwrap_or_else(|pos| pos);
                self.entries
                    .get(pos)
                    .map(|ce| ce.name.as_slice())
                    .filter(|found| found.starts_with(&dir))
            }
        }
    }

    /// `cache_tree_verify`: check every valid node of the cache tree
    /// against the entries.
    ///
    /// * `store`: only asked which objects are replaced, whose nodes git
    ///   does not check.
    pub fn verify_cache_tree(&self, store: &impl ObjectStore) -> Result<(), CacheTreeMismatch> {
        self.cache_tree
            .as_ref()
            .map_or(Ok(()), |tree| self.verify_one(store, tree, b""))
    }

    /// `verify_one`. `path` is empty or ends in `/`.
    fn verify_one(
        &self,
        store: &impl ObjectStore,
        tree: &CacheTree,
        path: &[u8],
    ) -> Result<(), CacheTreeMismatch> {
        let fail = |msg: String| Err(CacheTreeMismatch(msg));
        let text = String::from_utf8_lossy;
        tree.subtrees.iter().try_for_each(|sub| {
            self.verify_one(store, &sub.tree, &[path, &sub.name, b"/"].concat())
        })?;
        let Some(count) = tree.entry_count.filter(|_| !store.is_replaced(&tree.oid)) else {
            return Ok(());
        };
        let start = match self.name_pos(path) {
            Ok(pos) if self.entries[pos].is_sparse_dir() => return Ok(()),
            Ok(_) => {
                return fail(format!(
                    "directory '{}' is present in index, but not sparse",
                    text(path)
                ));
            }
            Err(pos) => pos,
        };
        let count = count as usize;
        let Some(entries) = self.entries[start..].get(..count) else {
            return fail("corrupted cache-tree has entries not present in index".to_owned());
        };
        let mut buffer = Vec::new();
        let mut i = 0;
        while let Some(entry) = entries.get(i) {
            if entry.has(CE_STAGEMASK | CE_INTENT_TO_ADD | CE_REMOVE) {
                return fail(format!(
                    "{} with flags 0x{:x} should not be in cache-tree",
                    text(&entry.name),
                    entry.flags
                ));
            }
            let Some(name) = entry.name.strip_prefix(path) else {
                return fail(format!(
                    "cache-tree for path {} covers '{}'",
                    text(path),
                    text(&entry.name)
                ));
            };
            let Some(slash) = name.iter().position(|&c| c == b'/') else {
                push_tree_entry(&mut buffer, entry.mode, name, &entry.oid);
                i += 1;
                continue;
            };
            let name = &name[..slash];
            let subtree = tree.subtree_pos(name).map(|pos| &tree.subtrees[pos].tree);
            // An empty subtree would never advance.
            match subtree.map(|sub| (sub.entry_count, &sub.oid)) {
                Ok((Some(sub_count @ 1..), oid)) => {
                    push_tree_entry(&mut buffer, S_IFDIR, name, oid);
                    i += sub_count as usize;
                }
                _ => return fail(format!("bad subtree '{}'", text(name))),
            }
        }
        let actual = hash_object(self.algo(), ObjectType::Tree, &buffer);
        if actual != tree.oid {
            return fail(format!(
                "cache-tree for path {} does not match. Expected {actual} got {}",
                text(path),
                tree.oid
            ));
        }
        Ok(())
    }
}

/// `write_index_as_tree`: read the index file, write it as a tree, and
/// save the updated cache tree in the index file if possible.
///
/// * `repo`: the repository.
/// * `index_path`: the index file.
/// * `options`: see [`IndexState::update_cache_tree`].
/// * `prefix`: return the tree of this directory instead of the top.
///
/// Not getting the lock, or failing to write the index, is not an error:
/// the next caller only has to do the same work again.
#[maybe_async::maybe_async]
pub async fn write_index_as_tree<R: IndexRepository>(
    repo: &R,
    index_path: &Path,
    options: &WriteTreeOptions,
    prefix: Option<&[u8]>,
) -> Result<ObjectId, WriteTreeError> {
    let lock = LockFile::hold(index_path, &LockOptions::default()).await;
    let mut index = IndexState::read(repo.hash_algo(), index_path, &ReadOptions::default())
        .await
        .map_err(WriteTreeError::UnreadableIndex)?;
    if options.ignore_cache_tree {
        index.cache_tree = None;
    }
    let was_valid = index.cache_tree_fully_valid(repo).await?;
    let oid = index
        .write_tree_unless(was_valid, repo, options, prefix)
        .await?;
    if let Ok(lock) = lock
        && !was_valid
    {
        let _ = index
            .write_locked(repo, lock, &WriteOptions::default())
            .await;
    }
    Ok(oid)
}
