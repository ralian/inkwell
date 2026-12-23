//! A repository on disk: the object store, the index's path and the work
//! tree together, from `struct repository` and `index_fd` in
//! `object-file.c`.
//!
//! [`Repository`] is what [`crate::read_cache`], [`crate::cache_tree`] and
//! [`crate::lockfile`] need to stage files and write trees without running
//! `git`. `plan/repository.md` lists its limits.

use std::io;
use std::path::{Path, PathBuf};

use crate::hash::{HashAlgo, ObjectId};
use crate::lockfile::LockRepository;
use crate::odb::{FileStore, ObjectStore, ObjectType, hash_object};
use crate::read_cache::{IndexConfig, IndexFileOptions, IndexRepository, worktree_path};
use crate::statinfo::Stat;
use crate::tempfile::{SharedRepository, fs};

/// A git directory with its objects, and a work tree.
///
/// ```no_run
/// # #[cfg(feature = "sync")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::path::Path;
/// use inkwell::cache_tree::WriteTreeOptions;
/// use inkwell::hash::HashAlgo;
/// use inkwell::lockfile::{LockRepository, hold_locked_index};
/// use inkwell::read_cache::*;
/// use inkwell::repository::Repository;
///
/// let config = IndexConfig::default();
/// let repo = Repository::open(Path::new(".git"), Path::new("."), HashAlgo::Sha1, config)?;
/// let lock = hold_locked_index(&repo)?;
/// let mut index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &ReadOptions::default())?;
/// index.add_file(&repo, b"src/main.rs", &AddFileOptions::default())?;
/// let tree = index.write_tree(&repo, &WriteTreeOptions::default(), None)?;
/// index.write_locked(&repo, lock, &WriteOptions::default())?;
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "sync"))]
/// # fn main() {}
/// ```
///
/// # Behavior to know about
///
/// - **Nothing is discovered.** The caller passes the paths, the hash
///   algorithm and the settings. Linked work trees, whose objects are in
///   another directory, cannot be opened.
/// - **Contents are not converted.** Line endings, filters and `ident` need
///   git's `convert` and `attr`, which are not ported. If a
///   `.gitattributes` file in the work tree or `info/attributes` could
///   apply to a file, hashing it fails with
///   [`io::ErrorKind::Unsupported`].
/// - **Other sources of attributes are not noticed.** Git also reads
///   `core.autocrlf`, `core.attributesFile` (by default
///   `~/.config/git/attributes`), the system's `gitattributes`, and a
///   `.gitattributes` that is in the index but missing from the work tree.
///   If one of them applies, the stored contents differ from git's.
/// - **Submodules with a repository are not supported.** Adding one fails
///   with [`io::ErrorKind::Unsupported`], and refreshing reports it as
///   changed.
/// - The limits of [`FileStore`] apply.
pub struct Repository {
    store: FileStore,
    git_dir: PathBuf,
    index_file: PathBuf,
    worktree: PathBuf,
    config: IndexConfig,
}

impl Repository {
    /// Open a repository whose layout is known.
    ///
    /// * `git_dir`: the git directory, usually `.git`, with `objects` in it.
    /// * `worktree`: the top of the work tree.
    /// * `algo`: the hash algorithm, from `extensions.objectFormat`.
    /// * `config`: the settings the index uses.
    ///
    /// Fails if one of the directories does not exist. The index may be
    /// missing, as in a new repository.
    #[maybe_async::maybe_async]
    pub async fn open(
        git_dir: &Path,
        worktree: &Path,
        algo: HashAlgo,
        config: IndexConfig,
    ) -> io::Result<Self> {
        let git_dir = fs::canonicalize(git_dir).await?;
        Ok(Self {
            store: FileStore::open(&git_dir.join("objects"), algo).await?,
            index_file: git_dir.join("index"),
            git_dir,
            worktree: fs::canonicalize(worktree).await?,
            config,
        })
    }

    /// The git directory, absolute and without symbolic links.
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// Fail if an attributes file could change how `name` is stored.
    #[maybe_async::maybe_async]
    async fn check_no_attributes(&self, name: &[u8]) -> io::Result<()> {
        const ATTRIBUTES: &str = ".gitattributes";
        let slashes = name.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
        let dirs = slashes.map(|(end, _)| worktree_path(&self.worktree, &name[..end]));
        let files = [
            self.git_dir.join("info/attributes"),
            self.worktree.join(ATTRIBUTES),
        ];
        for file in files
            .into_iter()
            .chain(dirs.map(|dir| dir.join(ATTRIBUTES)))
        {
            if exists(&file).await? {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("attributes are not supported: {}", file.display()),
                ));
            }
        }
        Ok(())
    }
}

#[maybe_async::maybe_async]
async fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path).await {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[maybe_async::maybe_async(AFIT)]
impl ObjectStore for Repository {
    fn hash_algo(&self) -> HashAlgo {
        self.store.hash_algo()
    }

    async fn has_object(&self, oid: &ObjectId) -> io::Result<bool> {
        self.store.has_object(oid).await
    }

    async fn read_object(&self, oid: &ObjectId) -> io::Result<Option<(ObjectType, Vec<u8>)>> {
        self.store.read_object(oid).await
    }

    async fn write_object(&self, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        self.store.write_object(kind, data).await
    }
}

#[maybe_async::maybe_async(AFIT)]
impl IndexRepository for Repository {
    fn index_config(&self) -> &IndexConfig {
        &self.config
    }

    fn worktree(&self) -> &Path {
        &self.worktree
    }

    /// Reads the whole file into memory. `renormalize` changes nothing, as
    /// files that would be converted are refused.
    async fn hash_file(
        &self,
        path: &[u8],
        _stat: &Stat,
        options: IndexFileOptions,
    ) -> io::Result<ObjectId> {
        self.check_no_attributes(path).await?;
        let data = fs::read(&worktree_path(&self.worktree, path)).await?;
        if options.write_object {
            self.write_object(ObjectType::Blob, &data).await
        } else {
            Ok(hash_object(self.hash_algo(), ObjectType::Blob, &data))
        }
    }

    async fn resolve_gitlink(&self, path: &[u8]) -> io::Result<Option<ObjectId>> {
        if !exists(&worktree_path(&self.worktree, path).join(".git")).await? {
            return Ok(None);
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "submodules are not supported",
        ))
    }
}

impl LockRepository for Repository {
    fn index_file(&self) -> &Path {
        &self.index_file
    }

    fn shared_repository(&self) -> SharedRepository {
        SharedRepository::Umask
    }

    fn lockfile_pid(&self) -> bool {
        false
    }
}
