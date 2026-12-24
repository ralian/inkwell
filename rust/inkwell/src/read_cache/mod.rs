//! The index (`.git/index`), from git's `read-cache.c` and
//! `read-cache-ll.h`.
//!
//! An [`IndexState`] is a list of [`CacheEntry`]s sorted by path and merge
//! stage, plus the extensions stored after them, of which the
//! [cache tree](crate::cache_tree) is the main one. This module holds the
//! in-memory side: lookup, insertion and removal. Reading and writing the
//! file is in [`IndexState::read`] and [`IndexState::write_locked`], and
//! comparing entries with the work tree in [`IndexState::refresh`] and
//! [`IndexState::match_stat`].
//!
//! With the `sync` feature (the default) the methods that do I/O block.
//! With `async` instead they are `async fn`s on tokio.
//!
//! What git reads from globals comes from an [`IndexRepository`].
//! `plan/read-cache.md` maps git's functions to this API and lists what is
//! not ported.

mod disk;
mod worktree;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use crate::cache_tree::CacheTree;
use crate::convert::EolChange;
use crate::hash::{HashAlgo, ObjectId};
use crate::odb::{ObjectStore, ObjectType};
use crate::statinfo::{
    CacheTime, S_IFDIR, S_IFGITLINK, S_IFLNK, S_IFMT, S_IFREG, Stat, StatData, StatPolicy,
};
use crate::verify_path::{PathProtection, verify_path};

pub use disk::{ReadOptions, WriteOptions};
pub use worktree::{
    AddFileOptions, AddOutcome, AddedFile, IssueKind, MatchOptions, RefreshIssue, RefreshOptions,
};
pub(crate) use worktree::{LeadingDirs, worktree_path};

/// `CE_STAGEMASK`: the merge stage within [`CacheEntry::flags`].
pub const CE_STAGEMASK: u32 = 0x3000;
/// `CE_EXTENDED`: the entry is stored with a second flag word.
pub const CE_EXTENDED: u32 = 0x4000;
/// `CE_VALID`: "assume unchanged"; the user promised not to edit the file.
pub const CE_VALID: u32 = 0x8000;
/// `CE_STAGESHIFT`: the position of [`CE_STAGEMASK`].
pub const CE_STAGESHIFT: u32 = 12;
/// `CE_UPDATE`: the file is to be checked out. In memory only.
pub const CE_UPDATE: u32 = 1 << 16;
/// `CE_REMOVE`: the entry is to be removed, and is not written. In memory
/// only.
pub const CE_REMOVE: u32 = 1 << 17;
/// `CE_UPTODATE`: known to match the work tree. In memory only.
pub const CE_UPTODATE: u32 = 1 << 18;
/// `CE_ADDED`: added by this process. In memory only.
pub const CE_ADDED: u32 = 1 << 19;
/// `CE_CONFLICTED`: was unmerged before
/// [`IndexState::unmerged_to_stage0`]. In memory only.
pub const CE_CONFLICTED: u32 = 1 << 23;
/// `CE_INTENT_TO_ADD`: from `git add -N`; the contents are not added yet.
pub const CE_INTENT_TO_ADD: u32 = 1 << 29;
/// `CE_SKIP_WORKTREE`: outside the sparse checkout.
pub const CE_SKIP_WORKTREE: u32 = 1 << 30;
/// `CE_EXTENDED_FLAGS`: the flags kept in the second flag word.
pub const CE_EXTENDED_FLAGS: u32 = CE_INTENT_TO_ADD | CE_SKIP_WORKTREE;

/// `SOMETHING_CHANGED`: an unclassified change, in [`IndexState::changes`].
pub const SOMETHING_CHANGED: u32 = 1 << 0;
/// `CE_ENTRY_CHANGED`: an entry was replaced or edited.
pub const CE_ENTRY_CHANGED: u32 = 1 << 1;
/// `CE_ENTRY_REMOVED`: an entry was removed.
pub const CE_ENTRY_REMOVED: u32 = 1 << 2;
/// `CE_ENTRY_ADDED`: an entry was added.
pub const CE_ENTRY_ADDED: u32 = 1 << 3;
/// `CACHE_TREE_CHANGED`: the cache tree was updated or invalidated.
pub const CACHE_TREE_CHANGED: u32 = 1 << 5;

/// Settings git reads from the configuration and the environment. The
/// default is git's default on this platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexConfig {
    /// `core.fileMode`: the file system's executable bits can be trusted.
    pub trust_executable_bit: bool,
    /// `core.symlinks`: the file system has symbolic links.
    pub has_symlinks: bool,
    /// `core.ignoreCase`. Adding files with this set needs `name-hash`,
    /// which is not ported, and fails.
    pub ignore_case: bool,
    /// `core.ignoreStat`: mark every updated entry [`CE_VALID`].
    pub assume_unchanged: bool,
    /// `core.trustctime`, `core.checkStat` and `core.useNanosec`.
    pub stat: StatPolicy,
    /// `core.protectHFS`, `core.protectNTFS` and `index.maxPathLen`.
    pub paths: PathProtection,
    /// `GIT_INDEX_VERSION` or else `index.version`: the format of a new
    /// index, 2 to 4. Anything else means the default.
    pub index_version: Option<u32>,
    /// `index.skipHash`: write zeros instead of a checksum.
    pub skip_hash: bool,
    /// `index.threads`, with `true` as `0` and `false` as `1`. Entries are
    /// always read on one thread; this only decides whether the `EOIE` and
    /// `IEOT` extensions, which let git use several, are written.
    pub threads: Option<u32>,
    /// `index.recordEndOfIndexEntries`: write the `EOIE` extension.
    pub record_end_of_index_entries: Option<bool>,
    /// `index.recordOffsetTable`: write the `IEOT` extension.
    pub record_offset_table: Option<bool>,
    /// `core.fsync` includes `index`.
    pub fsync: bool,
    /// `GIT_ALLOW_NULL_SHA1`: write entries whose object ID is null.
    pub allow_null_oid: bool,
}

// Unix defaults for these flags are not the type's derived defaults.
#[cfg_attr(not(unix), allow(clippy::derivable_impls))]
impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            trust_executable_bit: cfg!(unix),
            has_symlinks: cfg!(unix),
            ignore_case: false,
            assume_unchanged: false,
            stat: StatPolicy::default(),
            paths: PathProtection::default(),
            index_version: None,
            skip_hash: false,
            threads: None,
            record_end_of_index_entries: None,
            record_offset_table: None,
            fsync: false,
            allow_null_oid: false,
        }
    }
}

/// The parts of `struct repository` that the index uses beyond its object
/// store.
#[allow(async_fn_in_trait)]
#[maybe_async::maybe_async(AFIT)]
pub trait IndexRepository: ObjectStore {
    /// The repository's settings.
    fn index_config(&self) -> &IndexConfig;

    /// The top of the work tree, which entry names are relative to. Git
    /// has changed directory to it instead.
    fn worktree(&self) -> &Path;

    /// `index_fd`: the blob ID of a regular file in the work tree, after
    /// `convert_to_git` (line endings and filters).
    ///
    /// * `index`: the index, which can have attributes for the file.
    /// * `path`: the entry name.
    /// * `stat`: from `lstat`.
    /// * `options`: whether to store the blob and to renormalize.
    async fn hash_file(
        &self,
        index: &IndexState,
        path: &[u8],
        stat: &Stat,
        options: IndexFileOptions,
    ) -> io::Result<HashedFile>;

    /// `repo_resolve_gitlink_ref(path, "HEAD")`: the commit checked out in
    /// the submodule at `path`, or `None` if there is no repository.
    ///
    /// An error counts as unchanged, as in git, except
    /// [`io::ErrorKind::Unsupported`], which counts as changed.
    async fn resolve_gitlink(&self, path: &[u8]) -> io::Result<Option<ObjectId>>;
}

/// What [`IndexRepository::hash_file`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashedFile {
    /// The blob.
    pub oid: ObjectId,
    /// How the file's line endings would change if it were checked out again,
    /// if it was stored and `core.safecrlf` is `warn`. Git prints a warning.
    pub eol_change: Option<EolChange>,
    /// Why the file's filter failed. The blob then has the contents without
    /// it, as `filter.<name>.required` is not set.
    pub filter_error: Option<String>,
}

impl From<ObjectId> for HashedFile {
    fn from(oid: ObjectId) -> Self {
        Self {
            oid,
            eol_change: None,
            filter_error: None,
        }
    }
}

/// The `INDEX_*` flags of `index_fd`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexFileOptions {
    /// `INDEX_WRITE_OBJECT`: store the blob, not only hash it.
    pub write_object: bool,
    /// `INDEX_RENORMALIZE`: convert line endings even if the indexed blob
    /// has CRLF.
    pub renormalize: bool,
}

/// `struct cache_entry`: one path at one merge stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheEntry {
    /// `ce_stat_data`: what `lstat` said when the entry last matched.
    pub stat: StatData,
    /// `ce_mode`: `0o100644`, `0o100755`, [`S_IFLNK`], [`S_IFGITLINK`], or
    /// [`S_IFDIR`] for a sparse directory.
    pub mode: u32,
    /// `ce_flags`: a combination of the `CE_*` flags and the stage.
    pub flags: u32,
    /// The object the path points to.
    pub oid: ObjectId,
    /// The path from the top of the work tree, `/`-separated. A sparse
    /// directory ends in `/`.
    pub name: Vec<u8>,
}

impl CacheEntry {
    /// `make_transient_cache_entry`: an entry without stat data.
    ///
    /// * `mode`: any file mode; reduced by [`create_ce_mode`].
    /// * `oid`: the object.
    /// * `path`: the entry name.
    /// * `stage`: 0, or 1 to 3 for an unmerged path.
    /// * `protect`: the settings for [`verify_path`].
    ///
    /// `None` if the path is not valid.
    pub fn new(
        mode: u32,
        oid: ObjectId,
        path: &[u8],
        stage: u32,
        protect: &PathProtection,
    ) -> Option<Self> {
        verify_path(path, mode, protect)?;
        Some(Self {
            stat: StatData::default(),
            mode: create_ce_mode(mode),
            flags: create_ce_flags(stage),
            oid,
            name: path.to_vec(),
        })
    }

    /// `ce_stage`: 0 if merged, else 1 (base), 2 (ours) or 3 (theirs).
    pub fn stage(&self) -> u32 {
        (self.flags & CE_STAGEMASK) >> CE_STAGESHIFT
    }

    /// `S_ISSPARSEDIR`: whether the entry stands for a whole directory
    /// outside the sparse checkout.
    pub fn is_sparse_dir(&self) -> bool {
        self.mode == S_IFDIR
    }

    /// `S_ISGITLINK`: whether the entry is a submodule.
    pub fn is_gitlink(&self) -> bool {
        self.mode & S_IFMT == S_IFGITLINK
    }

    /// Whether any of `flags` is set.
    pub fn has(&self, flags: u32) -> bool {
        self.flags & flags != 0
    }

    /// `cmp_cache_name_compare`: the order of entries in the index.
    ///
    /// * `other`: the entry to compare with.
    pub fn index_order(&self, other: &Self) -> Ordering {
        (&self.name, self.stage()).cmp(&(&other.name, other.stage()))
    }

    /// Whether the entry is strictly below the directory `dir`.
    fn is_under(&self, dir: &[u8]) -> bool {
        self.name
            .strip_prefix(dir)
            .is_some_and(|rest| rest.first() == Some(&b'/'))
    }
}

/// `create_ce_flags`: the flags of an entry at `stage`.
pub const fn create_ce_flags(stage: u32) -> u32 {
    stage << CE_STAGESHIFT
}

/// `create_ce_mode`: the entry mode for a file with `mode`.
///
/// * `mode`: from `st_mode` or a tree. Exactly [`S_IFDIR`] is a sparse
///   directory; any other directory is a submodule.
pub const fn create_ce_mode(mode: u32) -> u32 {
    match mode & S_IFMT {
        S_IFLNK => S_IFLNK,
        S_IFDIR if mode == S_IFDIR => S_IFDIR,
        S_IFDIR | S_IFGITLINK => S_IFGITLINK,
        _ if mode & 0o100 != 0 => S_IFREG | 0o755,
        _ => S_IFREG | 0o644,
    }
}

/// An extension this port keeps as it was read, because its component is
/// not ported.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RawExtension {
    signature: [u8; 4],
    data: Vec<u8>,
    /// The `cache_changed` bits that make it out of date.
    stale_after: u32,
}

/// `struct index_state`: the index in memory.
#[derive(Clone, Debug)]
pub struct IndexState {
    pub(crate) entries: Vec<CacheEntry>,
    pub(crate) cache_tree: Option<CacheTree>,
    pub(crate) changes: u32,
    /// Set when the entries include sparse directories.
    pub(crate) sparse: bool,
    algo: HashAlgo,
    /// `None` until read or first written.
    version: Option<u32>,
    timestamp: CacheTime,
    oid: ObjectId,
    file_stat: StatData,
    /// Whether the index came from, or was written to, a file.
    on_disk: bool,
    extensions: Vec<RawExtension>,
}

/// The `ADD_CACHE_*` options of [`IndexState::add_entry`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddOptions {
    /// `ADD_CACHE_OK_TO_ADD`: the path may be new to the index.
    pub ok_to_add: bool,
    /// `ADD_CACHE_OK_TO_REPLACE`: remove entries that conflict because one
    /// path is a file and a directory.
    pub ok_to_replace: bool,
    /// `ADD_CACHE_SKIP_DFCHECK`: do not look for such conflicts.
    pub skip_df_check: bool,
    /// `ADD_CACHE_JUST_APPEND`: add at the end, without any check. The
    /// caller sorts the entries later with [`IndexState::sort`].
    pub just_append: bool,
    /// `ADD_CACHE_NEW_ONLY`: leave an existing entry as it is.
    pub new_only: bool,
    /// `ADD_CACHE_KEEP_CACHE_TREE`: do not invalidate the cache tree.
    pub keep_cache_tree: bool,
}

/// Why [`IndexState::add_entry`] refused an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddEntryError {
    /// The path is not in the index and
    /// [`AddOptions::ok_to_add`] was not set.
    NotInIndex(Vec<u8>),
    /// [`verify_path`] refused the path.
    InvalidPath(Vec<u8>),
    /// The path is a file here and a directory there, and
    /// [`AddOptions::ok_to_replace`] was not set.
    FileDirectoryConflict(Vec<u8>),
    /// The path is inside a sparse directory. Git expands the index then
    /// (`ensure_full_index`); `sparse-index` is not ported.
    InSparseDirectory(Vec<u8>),
}

impl fmt::Display for AddEntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (path, before, after) = match self {
            Self::NotInIndex(path) => (path, "", " is not in the index"),
            Self::InvalidPath(path) => (path, "invalid path ", ""),
            Self::FileDirectoryConflict(path) => {
                (path, "", " appears as both a file and as a directory")
            }
            Self::InSparseDirectory(path) => (path, "", " is inside a sparse directory"),
        };
        write!(f, "{before}'{}'{after}", String::from_utf8_lossy(path))
    }
}

impl std::error::Error for AddEntryError {}

impl From<AddEntryError> for io::Error {
    fn from(error: AddEntryError) -> Self {
        io::Error::new(io::ErrorKind::InvalidInput, error)
    }
}

impl IndexState {
    /// `INDEX_STATE_INIT`: an empty index.
    ///
    /// * `algo`: the repository's hash algorithm.
    pub fn new(algo: HashAlgo) -> Self {
        Self {
            entries: Vec::new(),
            cache_tree: None,
            changes: 0,
            sparse: false,
            algo,
            version: None,
            timestamp: CacheTime::default(),
            oid: algo.null_oid(),
            file_stat: StatData::default(),
            on_disk: false,
            extensions: Vec::new(),
        }
    }

    /// The repository's hash algorithm.
    pub fn algo(&self) -> HashAlgo {
        self.algo
    }

    /// The entries, in [`CacheEntry::index_order`].
    pub fn entries(&self) -> &[CacheEntry] {
        &self.entries
    }

    /// The format version read or written, or `None` for a new index.
    pub fn version(&self) -> Option<u32> {
        self.version
    }

    /// Choose the format version of the next write.
    ///
    /// * `version`: 2 to 4; `None` if it is anything else. 2 and 3 are the
    ///   same choice: the entries decide.
    pub fn set_version(&mut self, version: u32) -> Option<()> {
        (2..=4).contains(&version).then(|| {
            self.version = Some(version);
            self.changes |= SOMETHING_CHANGED;
        })
    }

    /// `cache_changed`: what changed since the index was read, a
    /// combination of [`CE_ENTRY_ADDED`] and the constants next to it.
    pub fn changes(&self) -> u32 {
        self.changes
    }

    /// The checksum at the end of the index file, null for a new index or
    /// one written with `index.skipHash`.
    pub fn oid(&self) -> &ObjectId {
        &self.oid
    }

    /// The cache tree, if there is one.
    pub fn cache_tree(&self) -> Option<&CacheTree> {
        self.cache_tree.as_ref()
    }

    /// Whether some entries are sparse directories.
    pub fn is_sparse(&self) -> bool {
        self.sparse
    }

    /// `is_index_unborn`: whether there is no index file yet.
    pub fn is_unborn(&self) -> bool {
        self.entries.is_empty() && self.timestamp.sec == 0
    }

    /// `unmerged_index`: whether any entry has a stage other than 0.
    pub fn is_unmerged(&self) -> bool {
        self.entries.iter().any(|ce| ce.stage() != 0)
    }

    /// `index_name_pos_sparse`: the position of `name` at stage 0, or as
    /// `Err` the position to insert it at.
    ///
    /// * `name`: the entry name.
    ///
    /// Unlike git's `index_name_pos`, this never expands a sparse index;
    /// see [`IndexState::sparse_dir_of`].
    pub fn name_pos(&self, name: &[u8]) -> Result<usize, usize> {
        self.name_stage_pos(name, 0)
    }

    /// `index_name_stage_pos`: like [`IndexState::name_pos`], for any
    /// stage.
    ///
    /// * `name`: the entry name.
    /// * `stage`: 0 to 3.
    pub fn name_stage_pos(&self, name: &[u8], stage: u32) -> Result<usize, usize> {
        self.entries
            .binary_search_by(|ce| (ce.name.as_slice(), ce.stage()).cmp(&(name, stage)))
    }

    /// The sparse directory entry that contains `name`, if any.
    ///
    /// * `name`: a path below the directory, not the directory itself.
    pub fn sparse_dir_of(&self, name: &[u8]) -> Option<&CacheEntry> {
        let pos = self.name_pos(name).err()?.checked_sub(1)?;
        self.entries
            .get(pos)
            .filter(|ce| self.sparse && ce.is_sparse_dir() && name.starts_with(&ce.name))
    }

    /// `die_path_inside_submodule`: the submodule that a path is inside of.
    ///
    /// * `path`: the path. `name/` is inside of `name`.
    pub fn submodule_of(&self, path: &[u8]) -> Option<&CacheEntry> {
        let slashes = path.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
        let found = slashes.filter_map(|(end, _)| self.name_pos(&path[..end]).ok());
        let mut found = found.map(|pos| &self.entries[pos]);
        found.find(|entry| entry.is_gitlink())
    }

    /// `index_name_is_other`: whether `name` is not in the index at any
    /// stage.
    ///
    /// * `name`: a path; one trailing `/` is ignored.
    pub fn name_is_other(&self, name: &[u8]) -> bool {
        let name = name.strip_suffix(b"/").unwrap_or(name);
        self.name_pos(name)
            .is_err_and(|pos| self.entries.get(pos).is_none_or(|ce| ce.name != name))
    }

    /// `index_name_pos_also_unmerged`: the position of `name`, preferring
    /// stage 0, then 2, 1 and 3.
    fn name_pos_also_unmerged(&self, name: &[u8]) -> Option<usize> {
        let pos = match self.name_pos(name) {
            Ok(pos) => return Some(pos),
            Err(pos) => pos,
        };
        let stage_at = |i: usize| {
            self.entries
                .get(i)
                .filter(|ce| ce.name == name)
                .map(CacheEntry::stage)
        };
        match (stage_at(pos)?, stage_at(pos + 1)) {
            (1, Some(2)) => Some(pos + 1),
            _ => Some(pos),
        }
    }

    /// `add_index_entry`: insert `entry`, or replace the entry with the
    /// same name and stage.
    ///
    /// * `entry`: the new entry. At stage 0 it replaces every unmerged
    ///   entry of its name.
    /// * `options`: what is allowed.
    /// * `protect`: the settings for [`verify_path`].
    pub fn add_entry(
        &mut self,
        entry: CacheEntry,
        options: AddOptions,
        protect: &PathProtection,
    ) -> Result<(), AddEntryError> {
        if options.just_append {
            self.insert(self.entries.len(), entry);
            return Ok(());
        }
        if self.sparse_dir_of(&entry.name).is_some() {
            return Err(AddEntryError::InSparseDirectory(entry.name));
        }
        if !options.keep_cache_tree {
            self.invalidate_path(&entry.name);
        }
        let pos = match self.name_stage_pos(&entry.name, entry.stage()) {
            Ok(pos) => {
                if !options.new_only {
                    self.replace_entry(pos, entry);
                }
                return Ok(());
            }
            Err(pos) => pos,
        };
        let mut ok_to_add = options.ok_to_add;
        if entry.stage() == 0 {
            let unmerged = self.entries[pos..]
                .iter()
                .take_while(|ce| ce.name == entry.name)
                .count();
            if unmerged > 0 {
                ok_to_add = true;
                self.remove_range(pos..pos + unmerged);
            }
        }
        if !ok_to_add {
            return Err(AddEntryError::NotInIndex(entry.name));
        }
        if verify_path(&entry.name, entry.mode, protect).is_none() {
            return Err(AddEntryError::InvalidPath(entry.name));
        }
        if !options.skip_df_check && !entry.has(CE_REMOVE) {
            let conflicts = self.file_directory_conflicts(&entry, pos);
            if !conflicts.is_empty() && !options.ok_to_replace {
                return Err(AddEntryError::FileDirectoryConflict(entry.name));
            }
            conflicts.into_iter().rev().for_each(|i| self.remove_at(i));
        }
        let pos = self
            .name_stage_pos(&entry.name, entry.stage())
            .unwrap_or_else(|pos| pos);
        self.insert(pos, entry);
        Ok(())
    }

    /// `check_file_directory_conflict`: the ascending positions of entries
    /// at `entry`'s stage that are below it, or that are one of its
    /// leading directories.
    fn file_directory_conflicts(&self, entry: &CacheEntry, pos: usize) -> Vec<usize> {
        let live = |ce: &CacheEntry| ce.stage() == entry.stage() && !ce.has(CE_REMOVE);
        let below = self.entries[pos..]
            .iter()
            .enumerate()
            .take_while(|(_, ce)| {
                ce.name.len() > entry.name.len() && ce.name.starts_with(&entry.name)
            })
            .filter(|(_, ce)| ce.is_under(&entry.name) && live(ce))
            .map(|(i, _)| pos + i);
        let name = &entry.name;
        let leading = (0..name.len())
            .filter(|&i| name[i] == b'/')
            .filter_map(|len| self.name_stage_pos(&name[..len], entry.stage()).ok())
            .filter(|&i| live(&self.entries[i]));
        leading.chain(below).collect()
    }

    /// `set_index_entry`, making room at `pos`.
    fn insert(&mut self, pos: usize, entry: CacheEntry) {
        self.sparse |= entry.is_sparse_dir();
        self.entries.insert(pos, entry);
        self.changes |= CE_ENTRY_ADDED;
    }

    /// `replace_index_entry`.
    fn replace_entry(&mut self, pos: usize, entry: CacheEntry) {
        self.sparse |= entry.is_sparse_dir();
        self.entries[pos] = entry;
        self.changes |= CE_ENTRY_CHANGED;
    }

    fn remove_range(&mut self, range: std::ops::Range<usize>) {
        self.entries.drain(range);
        self.changes |= CE_ENTRY_REMOVED;
    }

    /// `remove_index_entry_at`: remove one entry. Like git, this leaves
    /// the cache tree alone; see [`IndexState::invalidate_path`].
    ///
    /// * `pos`: its position.
    ///
    /// # Panics
    ///
    /// If `pos` is not a position in the index.
    pub fn remove_at(&mut self, pos: usize) {
        self.remove_range(pos..pos + 1);
    }

    /// `remove_file_from_index`: remove `path` at every stage and
    /// invalidate its directories in the cache tree.
    ///
    /// * `path`: the entry name. It need not exist, but it must not be
    ///   inside a sparse directory.
    pub fn remove_path(&mut self, path: &[u8]) -> Result<(), AddEntryError> {
        if self.sparse_dir_of(path).is_some() {
            return Err(AddEntryError::InSparseDirectory(path.to_vec()));
        }
        self.invalidate_path(path);
        let pos = self.name_pos(path).unwrap_or_else(|pos| pos);
        let count = self.entries[pos..]
            .iter()
            .take_while(|ce| ce.name == path)
            .count();
        if count > 0 {
            self.remove_range(pos..pos + count);
        }
        Ok(())
    }

    /// `remove_marked_cache_entries`: remove every entry with
    /// [`CE_REMOVE`].
    ///
    /// * `invalidate`: also invalidate their directories in the cache
    ///   tree.
    pub fn remove_marked(&mut self, invalidate: bool) {
        let before = self.entries.len();
        if invalidate {
            let marked: Vec<_> = self
                .entries
                .iter()
                .filter(|ce| ce.has(CE_REMOVE))
                .map(|ce| ce.name.clone())
                .collect();
            marked.iter().for_each(|name| self.invalidate_path(name));
        }
        self.entries.retain(|ce| !ce.has(CE_REMOVE));
        if self.entries.len() != before {
            self.changes |= CE_ENTRY_REMOVED;
        }
    }

    /// `ce->ce_flags`: set and clear flags of one entry. Stored flags count
    /// as a change to the index; in-memory flags do not.
    ///
    /// * `pos`: the entry's position.
    /// * `set`: flags to set.
    /// * `clear`: flags to clear first.
    ///
    /// # Panics
    ///
    /// If `pos` is not a position in the index, or if the stage would
    /// change, which could break the order of the entries.
    pub fn update_flags(&mut self, pos: usize, set: u32, clear: u32) {
        const STORED: u32 = CE_VALID | CE_EXTENDED_FLAGS;
        assert!(
            (set | clear) & CE_STAGEMASK == 0,
            "stages are part of the order"
        );
        let entry = &mut self.entries[pos];
        let old = entry.flags;
        entry.flags = old & !clear | set;
        if (old ^ entry.flags) & STORED != 0 {
            self.changes |= CE_ENTRY_CHANGED;
        }
    }

    /// `chmod_index_entry`: set or clear the executable bit.
    ///
    /// * `pos`: the entry's position.
    /// * `executable`: git's `+` or `-`.
    ///
    /// `None` if there is no regular file at `pos`.
    pub fn chmod_entry(&mut self, pos: usize, executable: bool) -> Option<()> {
        let entry = self.entries.get_mut(pos)?;
        if entry.mode & S_IFMT != S_IFREG {
            return None;
        }
        entry.mode = S_IFREG | if executable { 0o755 } else { 0o644 };
        let name = entry.name.clone();
        self.invalidate_path(&name);
        self.changes |= CE_ENTRY_CHANGED;
        Some(())
    }

    /// `index_state_unmerged_to_stage0`: replace each unmerged path by one
    /// entry at stage 0 with a null object ID and [`CE_CONFLICTED`].
    ///
    /// Returns whether there were any. A path may then be both a file and
    /// a directory, which the caller has to sort out before writing trees.
    pub fn unmerged_to_stage0(&mut self) -> bool {
        if !self.is_unmerged() {
            return false;
        }
        let null_oid = self.algo.null_oid();
        let mut merged: Vec<CacheEntry> = Vec::with_capacity(self.entries.len());
        for entry in std::mem::take(&mut self.entries) {
            if entry.stage() == 0 {
                merged.push(entry);
                continue;
            }
            // Git converts one stage after the other, so the mode of the
            // lowest stage is the one that stays.
            if merged.last().is_some_and(|last| last.name == entry.name) {
                continue;
            }
            self.invalidate_path(&entry.name);
            merged.push(CacheEntry {
                stat: StatData::default(),
                flags: CE_CONFLICTED,
                oid: null_oid,
                ..entry
            });
        }
        self.entries = merged;
        self.changes |= CE_ENTRY_ADDED | CE_ENTRY_REMOVED;
        true
    }

    /// Replace or remove many entries at once, and invalidate their directories
    /// in the cache tree.
    ///
    /// * `changes`: the new entry of each path, or `None` to remove it. The
    ///   entries that a path has at any stage go. No path may be both a file and
    ///   a directory afterwards.
    pub(crate) fn replace_paths(&mut self, changes: BTreeMap<Vec<u8>, Option<CacheEntry>>) {
        if changes.is_empty() {
            return;
        }
        changes.keys().for_each(|path| self.invalidate_path(path));
        self.entries.retain(|ce| !changes.contains_key(&ce.name));
        let added = changes.into_values().flatten();
        self.entries.extend(added);
        self.entries.sort_by(CacheEntry::index_order);
        self.changes |= CE_ENTRY_ADDED | CE_ENTRY_REMOVED;
    }

    /// `resolve_undo_clear_index`: forget how conflicts were resolved.
    pub fn clear_resolve_undo(&mut self) {
        let extensions = &mut self.extensions;
        extensions.retain(|extension| extension.signature != *disk::EXT_RESOLVE_UNDO);
    }

    /// Put the entries in order after
    /// [`AddOptions::just_append`], and drop the cache tree, as
    /// `overlay_tree_on_index` does.
    pub fn sort(&mut self) {
        self.cache_tree = None;
        self.entries.sort_by(CacheEntry::index_order);
    }

    /// `move_index_extensions`: take the cache tree and the other
    /// extensions that describe the same entries from `src`.
    ///
    /// * `src`: the index this one was computed from.
    pub fn take_extensions(&mut self, src: &mut Self) {
        self.cache_tree = src.cache_tree.take();
        self.extensions = std::mem::take(&mut src.extensions);
    }

    /// `cache_tree_invalidate_path`: mark the trees of the directories
    /// above `path` as out of date.
    ///
    /// * `path`: an entry name that is about to change.
    pub fn invalidate_path(&mut self, path: &[u8]) {
        if let Some(tree) = &mut self.cache_tree {
            tree.invalidate(path);
            self.changes |= CACHE_TREE_CHANGED;
        }
    }

    /// `read_blob_data_from_index`: the contents of the blob at `path`,
    /// from stage 2 during a merge.
    ///
    /// * `store`: the object store.
    /// * `path`: the entry name.
    ///
    /// `None` if the path is not in the index or is not a blob.
    #[maybe_async::maybe_async]
    pub async fn read_blob(
        &self,
        store: &impl ObjectStore,
        path: &[u8],
    ) -> io::Result<Option<Vec<u8>>> {
        let pos = self
            .name_pos(path)
            .or_else(|_| self.name_stage_pos(path, 2));
        let Ok(pos) = pos else {
            return Ok(None);
        };
        let object = store.read_object(&self.entries[pos].oid).await?;
        Ok(object
            .filter(|(kind, _)| *kind == ObjectType::Blob)
            .map(|(_, data)| data))
    }
}
