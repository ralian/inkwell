//! A repository on disk: the object store, the refs, the index's path and
//! the work tree together, from `struct repository` and `index_fd` in
//! `object-file.c`.
//!
//! [`Repository`] is what [`crate::read_cache`], [`crate::cache_tree`] and
//! [`crate::lockfile`] need to stage files and write trees without running
//! `git`, and it moves branches to new commits. `plan/repository.md` lists its limits.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::convert::{Conversion, Purpose};
use crate::filter::FilterRunner;
use crate::hash::{HashAlgo, ObjectId};
use crate::hook::Hooks;
use crate::lockfile::LockRepository;
use crate::odb::{FileStore, ObjectStore, ObjectType, OidPrefix, hash_object};
use crate::read_cache::{
    HashedFile, IndexConfig, IndexFileOptions, IndexRepository, IndexState, worktree_path,
};
use crate::refs::{
    Change, FileRefOptions, FileRefStore, RefError, RefList, RefStore, RefUpdate, RefValue,
    ReflogEntry, resolve_ref,
};
use crate::statinfo::Stat;
use crate::tempfile::{SharedRepository, fs};

/// A git directory with its objects and refs, and a work tree.
///
/// It is generic over its stores: `O` for objects and `R` for refs.
/// [`Repository::open`] uses the files that git uses, and
/// [`Repository::with_stores`] takes any others.
///
/// ```no_run
/// # #[cfg(feature = "sync")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::path::Path;
/// use inkwell::cache_tree::WriteTreeOptions;
/// use inkwell::hash::HashAlgo;
/// use inkwell::lockfile::{LockRepository, hold_locked_index};
/// use inkwell::odb::{ObjectStore, ObjectType};
/// use inkwell::read_cache::*;
/// use inkwell::refs::*;
/// use inkwell::repository::Repository;
///
/// let repo = Repository::open(
///     Path::new(".git"),
///     Path::new("."),
///     HashAlgo::Sha1,
///     IndexConfig::default(),
///     FileRefOptions::default(),
/// )?;
/// let lock = hold_locked_index(&repo)?;
/// let mut index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &ReadOptions::default())?;
/// index.add_file(&repo, b"src/main.rs", &AddFileOptions::default())?;
/// let tree = index.write_tree(&repo, &WriteTreeOptions::default(), None)?;
/// index.write_locked(&repo, lock, &WriteOptions::default())?;
///
/// // The first commit, on the branch that `HEAD` points to.
/// let who = "A <a@example.com> 1700000000 +0000";
/// let text = format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nfirst\n");
/// let commit = repo.write_object(ObjectType::Commit, text.as_bytes())?;
/// let log = RefLog {
///     committer: who.into(),
///     message: "commit (initial): first".into(),
///     create: false,
/// };
/// let update = RefUpdate::new("HEAD", Change::Set(RefValue::Id(commit)), Some(log));
/// repo.update_refs(&[update.expecting(Expected::Missing)])?;
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "sync"))]
/// # fn main() {}
/// ```
///
/// # Behavior to know about
///
/// - **Nothing is discovered.** The caller passes the paths, the hash
///   algorithm and the settings. [`crate::setup::Discovered`] finds them and
///   opens the repository.
/// - **New values of refs are checked, before anything else.** Each object
///   must exist, and `HEAD` and branches need a commit. Contents are not
///   checked against the ID. Updates made directly on [`Self::refs`] skip
///   these checks.
/// - **`ident` and encodings are not supported.** Hashing a file whose
///   attributes ask for one fails with [`io::ErrorKind::Unsupported`]. A file
///   whose filter is not configured is refused too, unlike in git.
/// - **Filters are programs, and hashing a file can run them.** Only those that
///   the caller passes are run. A `filter.<name>.process` keeps running until
///   the repository is dropped, which waits for its end.
/// - **Settings that convert files must be passed** to
///   [`Repository::with_conversion`]: `core.autocrlf`, `core.eol`,
///   `core.safecrlf`, the filters, and the attributes files of the user and
///   the system. Without it they are not noticed, and the stored contents can
///   differ from git's.
///   [`Discovered::open`](crate::setup::Discovered::open) does this.
/// - **Submodules with a repository are not supported.** Adding one fails
///   with [`io::ErrorKind::Unsupported`], and refreshing reports it as
///   changed.
/// - The limits of [`FileStore`] and [`FileRefStore`] apply to
///   repositories from [`Repository::open`].
pub struct Repository<O = FileStore, R = FileRefStore> {
    objects: O,
    refs: R,
    git_dir: PathBuf,
    index_file: PathBuf,
    worktree: PathBuf,
    config: IndexConfig,
    conversion: Conversion,
    filters: FilterRunner,
}

impl Repository {
    /// Open a repository with git's usual files, whose layout is known.
    ///
    /// * `git_dir`: the git directory, usually `.git`, with `objects` in it.
    /// * `worktree`: the top of the work tree.
    /// * `algo`: the hash algorithm, from `extensions.objectFormat`.
    /// * `config`: the settings the index uses.
    /// * `refs`: the settings for refs and reflogs.
    ///
    /// Fails if one of the directories does not exist, and with
    /// [`io::ErrorKind::Unsupported`] for a linked work tree or refs in
    /// `reftable` format. The index may be missing, as in a new repository.
    #[maybe_async::maybe_async]
    pub async fn open(
        git_dir: &Path,
        worktree: &Path,
        algo: HashAlgo,
        config: IndexConfig,
        refs: FileRefOptions,
    ) -> io::Result<Self> {
        // The refs first: they tell a linked work tree, which has no objects.
        let refs = FileRefStore::open(git_dir, algo, refs).await?;
        let objects = FileStore::open(&refs.git_dir().join("objects"), algo).await?;
        Self::with_stores(git_dir, worktree, config, objects, refs).await
    }
}

impl<O: ObjectStore, R: RefStore> Repository<O, R> {
    /// Join stores of any kind with an index and a work tree on disk.
    ///
    /// * `git_dir`: the directory of the index and `info/attributes`.
    /// * `worktree`: the top of the work tree.
    /// * `config`: the settings the index uses.
    /// * `objects`: the object store.
    /// * `refs`: the ref store.
    ///
    /// Fails if one of the directories does not exist, and with
    /// [`io::ErrorKind::InvalidInput`] if the stores use different hash
    /// algorithms.
    #[maybe_async::maybe_async]
    pub async fn with_stores(
        git_dir: &Path,
        worktree: &Path,
        config: IndexConfig,
        objects: O,
        refs: R,
    ) -> io::Result<Self> {
        if objects.hash_algo() != refs.hash_algo() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the objects and the refs use different hash algorithms",
            ));
        }
        let git_dir = fs::canonicalize(git_dir).await?;
        let worktree = fs::canonicalize(worktree).await?;
        Ok(Self {
            objects,
            refs,
            index_file: git_dir.join("index"),
            filters: FilterRunner::new(git_dir.clone(), worktree.clone()),
            git_dir,
            worktree,
            config,
            conversion: Conversion::default(),
        })
    }

    /// The hash algorithm of both stores.
    pub fn hash_algo(&self) -> HashAlgo {
        self.objects.hash_algo()
    }

    /// `ref_transaction_update`: whether a ref may get its new value.
    #[maybe_async::maybe_async]
    async fn check_new_value(&self, update: &RefUpdate) -> Result<(), RefError> {
        let Change::Set(RefValue::Id(oid)) = update.change else {
            return Ok(());
        };
        if oid.is_null() || oid.hash_algo() != Some(self.hash_algo()) {
            // No value at all, which the ref store refuses.
            return Ok(());
        }
        let name = || update.name.clone();
        match self.objects.read_object(&oid).await {
            Ok(Some((ObjectType::Commit, _))) => Ok(()),
            Ok(Some(_)) if self.is_branch(update).await => {
                Err(RefError::NotCommit { name: name(), oid })
            }
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(RefError::MissingObject { name: name(), oid }),
            Err(error) => Err(RefError::Object {
                name: name(),
                oid,
                error,
            }),
        }
    }

    /// `is_branch`. Unlike git's, it also notices a symbolic ref to a
    /// branch.
    #[maybe_async::maybe_async]
    async fn is_branch(&self, update: &RefUpdate) -> bool {
        let is_branch = |name: &[u8]| name == b"HEAD" || name.starts_with(b"refs/heads/");
        if is_branch(&update.name) || !update.follow {
            return is_branch(&update.name);
        }
        // The ref store reports what is wrong with a ref that has no end.
        let target = resolve_ref(&self.refs, &update.name).await;
        target.is_ok_and(|target| is_branch(&target.name))
    }
}

impl<O> Repository<O> {
    /// The same repository, running the `reference-transaction` hook when refs
    /// are updated. It can refuse updates. Other hooks are up to the caller.
    ///
    /// * `hooks`: the hooks of the repository.
    pub fn with_hooks(self, hooks: Arc<Hooks>) -> Self {
        let refs = self.refs.with_hooks(hooks);
        Self { refs, ..self }
    }
}

impl<O, R> Repository<O, R> {
    /// The same repository with another index, as with `GIT_INDEX_FILE`.
    ///
    /// * `index_file`: the index, which may not exist yet.
    pub fn with_index_file(self, index_file: PathBuf) -> Self {
        Self { index_file, ..self }
    }

    /// The same repository, converting files with these settings. Without
    /// this, only attributes in the repository are noticed.
    ///
    /// * `conversion`: the settings, from the configuration.
    pub fn with_conversion(self, conversion: Conversion) -> Self {
        Self { conversion, ..self }
    }

    /// The object store.
    pub fn objects(&self) -> &O {
        &self.objects
    }

    /// The ref store. Its updates do not check objects; use
    /// [`RefStore::update_refs`] of the repository for that.
    pub fn refs(&self) -> &R {
        &self.refs
    }

    /// The git directory, absolute and without symbolic links.
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// `is_repository_shallow`: the commits whose parents were left out by a
    /// shallow clone, from the file `shallow`.
    #[maybe_async::maybe_async]
    pub(crate) async fn shallow(&self, algo: HashAlgo) -> io::Result<HashSet<ObjectId>> {
        let text = match fs::read(&self.git_dir.join("shallow")).await {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
            result => result?,
        };
        let lines = text.split(|&byte| byte == b'\n');
        let whole = lines.filter(|line| line.len() == algo.hexsz());
        let prefixes = whole.filter_map(|line| OidPrefix::parse(algo, line));
        Ok(prefixes.map(|prefix| *prefix.first()).collect())
    }

    pub(crate) fn conversion(&self) -> &Conversion {
        &self.conversion
    }

    pub(crate) fn filters(&self) -> &FilterRunner {
        &self.filters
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
impl<O: ObjectStore, R: RefStore> ObjectStore for Repository<O, R> {
    fn hash_algo(&self) -> HashAlgo {
        self.objects.hash_algo()
    }

    async fn has_object(&self, oid: &ObjectId) -> io::Result<bool> {
        self.objects.has_object(oid).await
    }

    async fn read_object(&self, oid: &ObjectId) -> io::Result<Option<(ObjectType, Vec<u8>)>> {
        self.objects.read_object(oid).await
    }

    async fn write_object(&self, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        self.objects.write_object(kind, data).await
    }

    async fn find_prefix(&self, prefix: &OidPrefix) -> io::Result<Vec<ObjectId>> {
        self.objects.find_prefix(prefix).await
    }

    async fn object_type(&self, oid: &ObjectId) -> io::Result<Option<ObjectType>> {
        self.objects.object_type(oid).await
    }

    async fn approximate_count(&self) -> io::Result<usize> {
        self.objects.approximate_count().await
    }

    fn has_promisor_remote(&self) -> bool {
        self.objects.has_promisor_remote()
    }

    fn is_replaced(&self, oid: &ObjectId) -> bool {
        self.objects.is_replaced(oid)
    }
}

#[maybe_async::maybe_async(AFIT)]
impl<O: ObjectStore, R: RefStore> RefStore for Repository<O, R> {
    fn hash_algo(&self) -> HashAlgo {
        self.refs.hash_algo()
    }

    async fn read_ref(&self, name: &[u8]) -> Result<Option<RefValue>, RefError> {
        self.refs.read_ref(name).await
    }

    async fn list_refs(&self, prefix: &[u8]) -> Result<RefList, RefError> {
        self.refs.list_refs(prefix).await
    }

    /// Checks the new objects first, then leaves the rest to the ref store.
    async fn update_refs(&self, updates: &[RefUpdate]) -> Result<(), RefError> {
        for update in updates {
            self.check_new_value(update).await?;
        }
        self.refs.update_refs(updates).await
    }

    async fn read_reflog(&self, name: &[u8]) -> Result<Option<Vec<ReflogEntry>>, RefError> {
        self.refs.read_reflog(name).await
    }
}

#[maybe_async::maybe_async(AFIT)]
impl<O: ObjectStore, R: RefStore> IndexRepository for Repository<O, R> {
    fn index_config(&self) -> &IndexConfig {
        &self.config
    }

    fn worktree(&self) -> &Path {
        &self.worktree
    }

    /// Reads the whole file into memory, and runs its filter. Fails with
    /// [`io::ErrorKind::Unsupported`] if it needs a conversion that is not
    /// ported.
    async fn hash_file(
        &self,
        index: &IndexState,
        path: &[u8],
        _stat: &Stat,
        options: IndexFileOptions,
    ) -> io::Result<HashedFile> {
        let attributes = self.attributes(index, path).await?;
        let data = fs::read(&worktree_path(&self.worktree, path)).await?;
        let purpose = match options {
            IndexFileOptions {
                renormalize: true, ..
            } => Purpose::Renormalize,
            IndexFileOptions {
                write_object: true, ..
            } => Purpose::Store,
            _ => Purpose::Hash,
        };
        let conversion = &self.conversion;
        let cleaned = conversion.clean(path, data, &attributes, &self.filters);
        let (data, filter_error) = cleaned.await?;
        let converted = conversion.crlf_to_git(path, data, &attributes, purpose, self, index);
        let converted = converted.await?;
        let oid = if options.write_object {
            self.write_object(ObjectType::Blob, &converted.data).await?
        } else {
            hash_object(self.hash_algo(), ObjectType::Blob, &converted.data)
        };
        Ok(HashedFile {
            oid,
            eol_change: converted.eol_change,
            filter_error,
        })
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

impl<O, R> LockRepository for Repository<O, R> {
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
