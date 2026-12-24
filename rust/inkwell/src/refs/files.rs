//! Refs in a git directory, from `refs/files-backend.c`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::name::parents;
use super::packed::Packed;
use super::{
    Ref, RefError, RefList, RefStore, RefUpdate, RefValue, ReflogEntry, check_refname_format,
    check_store_name, parse_oid,
};
use crate::ctype::is_space;
use crate::hash::{HashAlgo, ObjectId};
use crate::hook::Hooks;
use crate::lockfile::{LOCK_SUFFIX, Retry};
use crate::read_cache::worktree_path;
use crate::tempfile::{SharedRepository, fs};

mod update;

const REFS: &[u8] = b"refs/";

/// How often to try again when another process creates or removes the same
/// directories or files.
const RACE_ATTEMPTS: usize = 3;

/// `enum log_refs_config`: which refs get a reflog when they are first
/// changed (`core.logAllRefUpdates`). An existing reflog is always
/// continued.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogRefs {
    /// `false`: none. Git's default for bare repositories.
    None,
    /// `true`: `HEAD`, branches, remote branches and notes. Git's default
    /// for repositories with a work tree.
    #[default]
    Normal,
    /// `always`: all refs.
    Always,
}

/// The settings that [`FileRefStore`] uses. The default is git's, for a
/// repository with a work tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileRefOptions {
    /// `core.logAllRefUpdates`.
    pub log_refs: LogRefs,
    /// `core.sharedRepository`, for files. Directories get the umask's
    /// permissions.
    pub shared: SharedRepository,
    /// `core.filesRefLockTimeout`: how long to wait for the lock on a ref.
    pub ref_lock_retry: Retry,
    /// `core.packedRefsTimeout`: how long to wait for the lock on
    /// `packed-refs`.
    pub packed_lock_retry: Retry,
}

impl Default for FileRefOptions {
    fn default() -> Self {
        Self {
            log_refs: LogRefs::Normal,
            shared: SharedRepository::Umask,
            ref_lock_retry: Retry::For(Duration::from_millis(100)),
            packed_lock_retry: Retry::For(Duration::from_secs(1)),
        }
    }
}

/// `struct files_ref_store`: the refs in a git directory, both loose files
/// and `packed-refs`, and the reflogs in `logs`.
///
/// # Behavior to know about
///
/// - **`HEAD` follows its branch.** An update of `HEAD` changes the branch
///   it points to, with both locked, and is logged for both. An update of
///   that branch is logged for `HEAD` too.
/// - **Updates are not atomic on disk.** Everything is locked and checked
///   first, but then the files are renamed one by one.
/// - **Objects are not checked.** A ref can be set to an object that does
///   not exist, and a branch to one that is not a commit.
///   [`Repository`](crate::repository::Repository) checks this.
/// - **Nothing is synced to disk**, as in git by default. After a power
///   failure, a ref that was just written can be empty.
/// - **The `reference-transaction` hook is only run after
///   [`FileRefStore::with_hooks`].**
/// - Repositories with `reftable`, and linked work trees, are refused.
pub struct FileRefStore {
    git_dir: PathBuf,
    algo: HashAlgo,
    options: FileRefOptions,
    hooks: Option<Arc<Hooks>>,
    packed: Mutex<Arc<Packed>>,
}

/// What `read_raw_ref` finds.
enum Raw {
    /// The contents, and whether they are from `packed-refs`. The name in a
    /// symbolic ref is not checked.
    Found { value: RefValue, packed: bool },
    /// No ref, but there may be a directory of that name.
    Missing { directory: bool },
}

impl FileRefStore {
    /// `files_ref_store_init`: open the refs of a repository.
    ///
    /// * `git_dir`: the git directory, usually `.git`.
    /// * `algo`: the repository's hash algorithm.
    /// * `options`: the repository's settings.
    ///
    /// Fails with [`io::ErrorKind::Unsupported`] for a linked work tree or a
    /// repository that uses `reftable`.
    #[maybe_async::maybe_async]
    pub async fn open(git_dir: &Path, algo: HashAlgo, options: FileRefOptions) -> io::Result<Self> {
        let git_dir = fs::canonicalize(git_dir).await?;
        if !fs::metadata(&git_dir).await?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        for (name, reason) in [
            ("commondir", "linked work trees are not supported"),
            ("reftable", "refs in reftable format are not supported"),
        ] {
            match fs::symlink_metadata(&git_dir.join(name)).await {
                Ok(_) => return Err(io::Error::new(io::ErrorKind::Unsupported, reason)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Self {
            git_dir,
            algo,
            options,
            hooks: None,
            packed: Mutex::default(),
        })
    }

    /// The same refs, running the `reference-transaction` hook when they are
    /// updated. It can refuse updates.
    ///
    /// * `hooks`: the hooks of the repository.
    pub fn with_hooks(self, hooks: Arc<Hooks>) -> Self {
        Self {
            hooks: Some(hooks),
            ..self
        }
    }

    /// The git directory, absolute and without symbolic links.
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// `files_ref_path`. The name must be safe.
    fn ref_path(&self, name: &[u8]) -> PathBuf {
        worktree_path(&self.git_dir, name)
    }

    /// `files_reflog_path`. The name must be safe.
    fn log_path(&self, name: &[u8]) -> PathBuf {
        worktree_path(&self.git_dir.join("logs"), name)
    }

    fn packed_path(&self) -> PathBuf {
        self.git_dir.join("packed-refs")
    }

    /// `get_snapshot`: `packed-refs` as it is now.
    #[maybe_async::maybe_async]
    async fn packed(&self) -> Result<Arc<Packed>, RefError> {
        let known = {
            let packed = self.packed.lock();
            Arc::clone(&packed.unwrap_or_else(PoisonError::into_inner))
        };
        let path = self.packed_path();
        match known.reread(&path, self.algo).await {
            Ok(None) => Ok(known),
            Ok(Some(new)) => Ok(self.keep_packed(new)),
            Err(error) => Err(RefError::Io { path, error }),
        }
    }

    fn keep_packed(&self, packed: Packed) -> Arc<Packed> {
        let packed = Arc::new(packed);
        *self.packed.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&packed);
        packed
    }

    /// `read_ref_internal`: look for a loose ref, then for a packed one.
    #[maybe_async::maybe_async]
    async fn read_raw(&self, name: &[u8]) -> Result<Raw, RefError> {
        let loose = self.read_loose(name).await?;
        let Raw::Missing { directory } = loose else {
            return Ok(loose);
        };
        let packed = self.packed().await?;
        Ok(match packed.find(name) {
            Some(record) => Raw::Found {
                value: RefValue::Id(record.oid),
                packed: true,
            },
            None => Raw::Missing { directory },
        })
    }

    /// Read a loose ref. Another process may replace it by a directory or a
    /// symbolic link meanwhile, so an unexpected result is tried again.
    #[maybe_async::maybe_async]
    async fn read_loose(&self, name: &[u8]) -> Result<Raw, RefError> {
        let path = self.ref_path(name);
        let mut last = None;
        for _ in 0..RACE_ATTEMPTS {
            let error = match self.try_read_loose(name, &path).await? {
                Ok(raw) => return Ok(raw),
                Err(error) => error,
            };
            last = Some(error);
        }
        let error = last.unwrap_or_else(|| io::ErrorKind::NotFound.into());
        Err(RefError::Io { path, error })
    }

    /// One attempt of [`Self::read_loose`]. The inner error is from the file
    /// system.
    #[maybe_async::maybe_async]
    async fn try_read_loose(
        &self,
        name: &[u8],
        path: &Path,
    ) -> Result<Result<Raw, io::Error>, RefError> {
        let metadata = match fs::symlink_metadata(path).await {
            Ok(metadata) => metadata,
            Err(e) if is_absent(&e) => return Ok(Ok(Raw::Missing { directory: false })),
            Err(e) => return Ok(Err(e)),
        };
        if metadata.is_dir() {
            return Ok(Ok(Raw::Missing { directory: true }));
        }
        if metadata.is_symlink() {
            // `core.preferSymlinkRefs`. Other links are read like files.
            let target = match fs::read_link(path).await {
                Ok(target) => os_bytes(target.into_os_string()),
                Err(e) => return Ok(Err(e)),
            };
            if target.starts_with(REFS) && check_store_name(&target).is_some() {
                let value = RefValue::Symbolic(target);
                return Ok(Ok(Raw::Found {
                    value,
                    packed: false,
                }));
            }
        }
        let text = match fs::read(path).await {
            Ok(text) => text,
            Err(e) => return Ok(Err(e)),
        };
        match parse_loose(self.algo, &text) {
            Some(value) => Ok(Ok(Raw::Found {
                value,
                packed: false,
            })),
            None => Err(RefError::Broken {
                name: name.to_vec(),
                reason: "it contains neither an object ID nor a ref",
            }),
        }
    }

    /// `loose_fill_ref_dir`: add the loose refs that start with `prefix`,
    /// which are below the directory `top`.
    #[maybe_async::maybe_async]
    async fn add_loose(
        &self,
        top: &[u8],
        prefix: &[u8],
        found: &mut BTreeMap<Vec<u8>, Result<Ref, RefError>>,
    ) {
        let mut pending = vec![top.to_vec()];
        while let Some(dir) = pending.pop() {
            let path = self.ref_path(&dir);
            let entries = match fs::file_names(&path).await {
                Ok(entries) => entries,
                Err(e) if is_absent(&e) => continue,
                Err(error) => {
                    found.insert(dir, Err(RefError::Io { path, error }));
                    continue;
                }
            };
            for entry in entries.into_iter().map(os_bytes) {
                if entry.starts_with(b".") || entry.ends_with(LOCK_SUFFIX.as_bytes()) {
                    continue;
                }
                let mut name = [&dir[..], &entry].concat();
                let is_dir = fs::metadata(&self.ref_path(&name)).await;
                if is_dir.is_ok_and(|metadata| metadata.is_dir()) {
                    name.push(b'/');
                    if name.starts_with(prefix) || prefix.starts_with(&name) {
                        pending.push(name);
                    }
                } else if name.starts_with(prefix) {
                    let value = match self.read_loose(&name).await {
                        Ok(Raw::Found { value, .. }) => check_value(&name, value),
                        // Deleted or packed since the directory was read.
                        Ok(Raw::Missing { .. }) => continue,
                        Err(e) => Err(e),
                    };
                    let value = value.and_then(|value| listed(name.clone(), value, None));
                    found.insert(name, value);
                }
            }
        }
    }
}

#[maybe_async::maybe_async(AFIT)]
impl RefStore for FileRefStore {
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    async fn read_ref(&self, name: &[u8]) -> Result<Option<RefValue>, RefError> {
        check_name(name)?;
        match self.read_raw(name).await? {
            Raw::Found { value, .. } => check_value(name, value).map(Some),
            Raw::Missing { .. } => Ok(None),
        }
    }

    async fn list_refs(&self, prefix: &[u8]) -> Result<RefList, RefError> {
        let top = if REFS.starts_with(prefix) {
            REFS
        } else {
            let end = prefix.iter().rposition(|&byte| byte == b'/');
            &prefix[..end.map_or(0, |end| end + 1)]
        };
        if !top.starts_with(REFS) || !is_plain_directory(top) {
            return Ok(RefList::default());
        }
        let mut loose = BTreeMap::new();
        self.add_loose(top, prefix, &mut loose).await;
        // After the loose refs, so that one that is packed meanwhile is not
        // missed.
        let packed = self.packed().await?;
        let records = packed.with_prefix(prefix).map(|record| {
            let name = packed.name(record).to_vec();
            let value = check_value(&name, RefValue::Id(record.oid));
            let found = value.and_then(|value| listed(name.clone(), value, record.peeled));
            (name, found)
        });
        let mut found: BTreeMap<_, _> = records.collect();
        found.extend(loose);
        let mut list = RefList::default();
        for result in found.into_values() {
            match result {
                Ok(found) => list.refs.push(found),
                Err(problem) => list.problems.push(problem),
            }
        }
        Ok(list)
    }

    async fn update_refs(&self, updates: &[RefUpdate]) -> Result<(), RefError> {
        update::run(self, updates).await
    }

    async fn read_reflog(&self, name: &[u8]) -> Result<Option<Vec<ReflogEntry>>, RefError> {
        check_name(name)?;
        let path = self.log_path(name);
        let text = match fs::read(&path).await {
            Ok(text) => text,
            Err(e) if is_absent(&e) || e.kind() == io::ErrorKind::IsADirectory => {
                return Ok(None);
            }
            Err(error) => return Err(RefError::Io { path, error }),
        };
        let lines = text.split_inclusive(|&byte| byte == b'\n');
        let lines = lines.filter_map(|line| line.strip_suffix(b"\n"));
        let entries = lines.filter_map(|line| ReflogEntry::parse(self.algo, line));
        Ok(Some(entries.collect()))
    }
}

/// Whether nothing is there. `NotADirectory` means that a file is where one
/// of the directories above would have to be.
fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn check_name(name: &[u8]) -> Result<(), RefError> {
    check_store_name(name).ok_or_else(|| RefError::InvalidName {
        name: name.to_vec(),
    })
}

/// Refuse contents that cannot be right.
fn check_value(name: &[u8], value: RefValue) -> Result<RefValue, RefError> {
    let reason = match &value {
        RefValue::Id(oid) if oid.is_null() => "it contains the null object ID",
        RefValue::Symbolic(target) if check_store_name(target).is_none() => {
            "it points to an invalid name"
        }
        _ => return Ok(value),
    };
    let name = name.to_vec();
    Err(RefError::Broken { name, reason })
}

fn listed(name: Vec<u8>, value: RefValue, peeled: Option<ObjectId>) -> Result<Ref, RefError> {
    match check_refname_format(&name, super::NameRules::default()) {
        Some(()) => Ok(Ref {
            name,
            value,
            peeled,
        }),
        None => Err(RefError::InvalidName { name }),
    }
}

/// Whether `dir`, which ends in `/`, stays below where it starts.
fn is_plain_directory(dir: &[u8]) -> bool {
    parents(dir)
        .filter_map(|parent| parent.rsplit(|&byte| byte == b'/').next())
        .all(|component| !matches!(component, b"" | b"." | b".."))
        && !dir.contains(&0)
}

/// `parse_loose_ref_contents`: what the file of a ref says. An ID may be
/// followed by other text, as in `FETCH_HEAD`.
fn parse_loose(algo: HashAlgo, text: &[u8]) -> Option<RefValue> {
    let end = text.iter().rposition(|&byte| !is_space(byte))? + 1;
    let text = &text[..end];
    if let Some(target) = text.strip_prefix(b"ref:") {
        let start = target.iter().position(|&byte| !is_space(byte));
        let target = &target[start.unwrap_or(target.len())..];
        return Some(RefValue::Symbolic(target.to_vec()));
    }
    let (oid, rest) = parse_oid(algo, text)?;
    let ends = rest.first().is_none_or(|&byte| is_space(byte));
    ends.then_some(RefValue::Id(oid))
}

fn os_bytes(name: std::ffi::OsString) -> Vec<u8> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::into_vec(name);
    #[cfg(not(unix))]
    return name.to_string_lossy().into_owned().into_bytes();
}
