//! Lock files, from git's `lockfile.c` and `lockfile.h`, and
//! `repo_hold_locked_index` from `repository.c`.
//!
//! To change `foo`, git creates `foo.lock` with `O_EXCL`, writes the new
//! contents into it, and renames it over `foo`. Creating the lock file is
//! the lock: a second writer finds it already there. A [`LockFile`] is that
//! lock. It is held for as long as the value lives, so the place where the
//! lock is held is a lexical block:
//!
//! ```
//! # #[cfg(feature = "sync")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::io::Write;
//! use inkwell::lockfile::{LockFile, LockOptions};
//!
//! let dir = std::env::temp_dir().join(format!("inkwell-lock-doc-{}", std::process::id()));
//! std::fs::create_dir_all(&dir)?;
//! let config = dir.join("config");
//! {
//!     let mut lock = LockFile::hold(&config, &LockOptions::default())?;
//!     lock.file().expect("open after hold").write_all(b"[core]\n")?;
//!     lock.commit()?;
//! }
//! assert_eq!(std::fs::read(&config)?, b"[core]\n");
//! {
//!     let mut lock = LockFile::hold(&config, &LockOptions::default())?;
//!     lock.file().expect("open after hold").write_all(b"discarded")?;
//! }
//! assert_eq!(std::fs::read(&config)?, b"[core]\n");
//! # std::fs::remove_dir_all(&dir)?;
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "sync"))]
//! # fn main() {}
//! ```
//!
//! Leaving the block without [`LockFile::commit`] rolls back: `foo.lock`
//! is removed and `foo` is untouched. That covers early returns, `?` and
//! panics that unwind, which git handled with `rollback_lock_file` calls and
//! its `atexit` handler. Signals and `std::process::exit` run no
//! destructors; see [`crate::tempfile`].
//!
//! With the `sync` feature (the default) the methods block. With `async`
//! instead, the same methods are `async fn`s on tokio, and waiting for a
//! busy lock ([`Retry`]) sleeps without blocking a thread. Dropping the
//! lock always removes the file with a blocking call, since `Drop` cannot
//! be async.
//!
//! `plan/lockfile.md` maps git's functions and flags to this API.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::tempfile::{File, SharedRepository, TempFile, fs};

/// `LOCK_SUFFIX`: appended to a path to name its lock file.
pub const LOCK_SUFFIX: &str = ".lock";

/// `LOCK_PID_INFIX`: inserted before [`LOCK_SUFFIX`] to name the file that
/// records the holder's process ID (`foo~pid.lock`). `~` cannot appear in
/// a ref name, so this never collides with a ref's lock.
pub const LOCK_PID_INFIX: &str = "~pid";

/// Symbolic links followed by `resolve_symlink` before giving up.
const MAX_SYMLINK_DEPTH: usize = 5;

/// `INITIAL_BACKOFF_MS` and `BACKOFF_MAX_MULTIPLIER`: the first wait is
/// about 1 ms and waits grow quadratically to about 1 s.
const INITIAL_BACKOFF_MS: u64 = 1;
const BACKOFF_MAX_MULTIPLIER: u64 = 1000;

/// How long to keep trying when the lock is held by someone else: git's
/// `timeout_ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Retry {
    /// `timeout_ms == 0`: try exactly once.
    #[default]
    Once,
    /// `timeout_ms > 0`: retry with backoff for at least this long.
    For(Duration),
    /// `timeout_ms == -1`: retry until the lock is free.
    Forever,
}

/// How to take a lock: git's `flags`, `timeout_ms`, `mode`, the
/// repository's `core.sharedRepository` and the global `core.lockfilePid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockOptions {
    /// `LOCK_NO_DEREF`: lock the path itself, even if it is a symbolic
    /// link. Otherwise the link is followed and its target is locked and,
    /// on commit, replaced.
    pub no_deref: bool,
    /// What to do while someone else holds the lock.
    pub retry: Retry,
    /// Permission bits for the lock file before the umask: `0o666` unless
    /// a caller such as the credential store wants `0o600`.
    pub mode: u32,
    /// `core.lockfilePid`: also write `foo~pid.lock` with this process's
    /// ID, so that a stale lock can name its holder.
    pub pid_file: bool,
    /// `core.sharedRepository` of the repository the file belongs to.
    pub shared: SharedRepository,
}

impl Default for LockOptions {
    fn default() -> Self {
        Self {
            no_deref: false,
            retry: Retry::Once,
            mode: 0o666,
            pid_file: false,
            shared: SharedRepository::Umask,
        }
    }
}

impl LockOptions {
    /// The options `repo_hold_lock_file_for_update` uses for `repo`: its
    /// shared permissions and `core.lockfilePid`, one try, mode `0o666`.
    ///
    /// * `repo`: the repository whose settings apply.
    pub fn for_repository(repo: &impl LockRepository) -> Self {
        Self {
            pid_file: repo.lockfile_pid(),
            shared: repo.shared_repository(),
            ..Self::default()
        }
    }
}

/// The parts of `struct repository` that locking reads.
pub trait LockRepository {
    /// `repo->index_file`: the path of the index, usually `.git/index`.
    fn index_file(&self) -> &Path;
    /// `core.sharedRepository`.
    fn shared_repository(&self) -> SharedRepository;
    /// `core.lockfilePid`.
    fn lockfile_pid(&self) -> bool;
}

/// A held lock on a file: `struct lock_file` while it is locked.
///
/// Dropping it is `rollback_lock_file`.
#[derive(Debug)]
pub struct LockFile {
    pid_file: Option<TempFile>,
    tempfile: TempFile,
    target: PathBuf,
}

#[maybe_async::maybe_async]
impl LockFile {
    /// `hold_lock_file_for_update_timeout_mode`: lock `path` and open
    /// `path.lock` for writing.
    ///
    /// * `path`: the file to lock. It need not exist.
    /// * `options`: symbolic-link handling, retries, mode and permissions.
    ///
    /// Git's `LOCK_DIE_ON_ERROR` and `LOCK_REPORT_ON_ERROR` are the
    /// caller's choice of what to do with the [`LockError`], whose
    /// `Display` is git's `unable_to_lock_message`.
    pub async fn hold(path: impl AsRef<Path>, options: &LockOptions) -> Result<Self, LockError> {
        let path = path.as_ref();
        match lock_with_retry(path, options).await {
            Ok(lock) => Ok(lock),
            Err(error) => Err(LockError::new(path, error).await),
        }
    }

    /// `close_lock_file_gently`: close the lock file, keeping the lock.
    /// Another program can then read what was written. Does nothing if it
    /// is already closed.
    pub async fn close(&mut self) -> io::Result<()> {
        self.tempfile.close().await
    }

    /// `reopen_lock_file`: open the closed lock file again, truncated.
    ///
    /// # Panics
    ///
    /// If the lock file is still open.
    pub async fn reopen(&mut self) -> io::Result<&mut File> {
        self.tempfile.reopen().await
    }

    /// `commit_lock_file`: close the lock file and rename it over the
    /// locked file, releasing the lock.
    ///
    /// On failure the lock file is removed, the locked file is unchanged,
    /// and the error from closing or renaming is returned.
    pub async fn commit(self) -> io::Result<()> {
        let target = self.target.clone();
        self.commit_to(&target).await
    }

    /// `commit_lock_file_to`: like [`LockFile::commit`], but rename the
    /// lock file to `path` instead.
    ///
    /// * `path`: the destination, on the same file system as the lock.
    pub async fn commit_to(self, path: &Path) -> io::Result<()> {
        let Self {
            pid_file, tempfile, ..
        } = self;
        if let Some(pid_file) = pid_file {
            let _ = pid_file.delete().await;
        }
        tempfile.rename(path).await
    }

    /// `rollback_lock_file`: remove the lock file without touching the
    /// locked file. Dropping the lock does the same but cannot report an
    /// error.
    pub async fn rollback(self) -> io::Result<()> {
        let Self {
            pid_file, tempfile, ..
        } = self;
        if let Some(pid_file) = pid_file {
            let _ = pid_file.delete().await;
        }
        tempfile.delete().await
    }
}

impl LockFile {
    /// `get_lock_file_path`: the absolute path of the lock file,
    /// `foo.lock`.
    pub fn path(&self) -> &Path {
        self.tempfile.path()
    }

    /// `get_locked_file_path`: the absolute path of the locked file,
    /// `foo`, after following symbolic links unless
    /// [`LockOptions::no_deref`] was set.
    pub fn locked_path(&self) -> &Path {
        &self.target
    }

    /// `get_lock_file_fd`: the open lock file, or `None` after
    /// [`LockFile::close`].
    pub fn file(&mut self) -> Option<&mut File> {
        self.tempfile.file()
    }
}

/// `repo_hold_locked_index`: lock `repo`'s index file.
///
/// * `repo`: the repository; [`LockRepository::index_file`] is locked with
///   [`LockOptions::for_repository`].
#[maybe_async::maybe_async]
pub async fn hold_locked_index(repo: &impl LockRepository) -> Result<LockFile, LockError> {
    LockFile::hold(repo.index_file(), &LockOptions::for_repository(repo)).await
}

/// Who holds a lock that could not be taken, from its `~pid.lock` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockHolder {
    /// No readable PID file, or the process could not be checked.
    Unknown,
    /// The recorded process exists (or the PID was reused).
    Running(u64),
    /// The recorded process is gone, so the lock is probably stale.
    Stale(u64),
}

/// A failure to take a lock, with git's `unable_to_lock_message` as its
/// `Display`.
#[derive(Debug)]
pub struct LockError {
    path: PathBuf,
    error: io::Error,
    holder: LockHolder,
}

#[maybe_async::maybe_async]
impl LockError {
    async fn new(path: &Path, error: io::Error) -> Self {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let holder = if error.kind() == io::ErrorKind::AlreadyExists {
            read_holder(&with_suffix(&path, LOCK_PID_INFIX)).await
        } else {
            LockHolder::Unknown
        };
        Self {
            path,
            error,
            holder,
        }
    }
}

impl LockError {
    /// Whether the lock file already existed: someone else holds the lock,
    /// or a crashed process left it behind.
    pub fn is_held(&self) -> bool {
        self.error.kind() == io::ErrorKind::AlreadyExists
    }

    /// The file that could not be locked, made absolute but with symbolic
    /// links not followed, as git reports it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The holder named by the PID file, if [`LockError::is_held`].
    pub fn holder(&self) -> LockHolder {
        self.holder
    }

    /// The error from creating the lock file.
    pub fn io_error(&self) -> &io::Error {
        &self.error
    }
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = strerror(&self.error);
        let path = self.path.display();
        if !self.is_held() {
            return write!(f, "Unable to create '{path}{LOCK_SUFFIX}': {reason}");
        }
        write!(f, "Unable to create '{path}{LOCK_SUFFIX}': {reason}.\n\n")?;
        match self.holder {
            LockHolder::Running(pid) => write!(
                f,
                "Lock may be held by process {pid}; if no git process is running, \
                 the lock file may be stale (PIDs can be reused)"
            ),
            LockHolder::Stale(pid) => write!(
                f,
                "Lock was held by process {pid}, which is no longer running; \
                 the lock file appears to be stale"
            ),
            LockHolder::Unknown => f.write_str(
                "Another git process seems to be running in this repository, \
                 or the lock file may be stale",
            ),
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

impl From<LockError> for io::Error {
    fn from(error: LockError) -> Self {
        let message = error.to_string();
        io::Error::new(error.error.kind(), message)
    }
}

/// `lock_file_timeout`: try to lock, sleeping between tries while the
/// lock is held, as long as `options.retry` allows.
#[maybe_async::maybe_async]
async fn lock_with_retry(path: &Path, options: &LockOptions) -> io::Result<LockFile> {
    let deadline = match options.retry {
        Retry::Once => return lock_once(path, options).await,
        Retry::For(timeout) => Some(timeout),
        Retry::Forever => None,
    };
    let mut remaining = deadline.unwrap_or_default();
    let mut jitter = Jitter::new();
    let mut n = 1;
    let mut multiplier = 1;
    loop {
        match lock_once(path, options).await {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if deadline.is_some() && remaining.is_zero() {
                    return Err(e);
                }
            }
            result => return result,
        }
        let backoff_ms = multiplier * INITIAL_BACKOFF_MS;
        let wait = Duration::from_millis((750 + jitter.next() % 500) * backoff_ms / 1000);
        fs::sleep(wait).await;
        remaining = remaining.saturating_sub(wait);
        multiplier += 2 * n + 1;
        if multiplier > BACKOFF_MAX_MULTIPLIER {
            multiplier = BACKOFF_MAX_MULTIPLIER;
        } else {
            n += 1;
        }
    }
}

/// `lock_file`: one attempt to create the lock file and, if enabled, its
/// PID file.
#[maybe_async::maybe_async]
async fn lock_once(path: &Path, options: &LockOptions) -> io::Result<LockFile> {
    let base = if options.no_deref {
        path.to_owned()
    } else {
        resolve_symlink(path.to_owned()).await
    };
    let target = std::path::absolute(&base)?;
    let tempfile =
        TempFile::create(&with_suffix(&target, ""), options.mode, options.shared).await?;
    let pid_file = if options.pid_file {
        create_pid_file(&with_suffix(&target, LOCK_PID_INFIX), options.mode).await
    } else {
        None
    };
    Ok(LockFile {
        pid_file,
        tempfile,
        target,
    })
}

/// `resolve_symlink`: follow up to five symbolic links from `path`. A
/// relative link replaces the last component. Stops quietly at the first
/// path that is not a link or cannot be read.
#[maybe_async::maybe_async]
async fn resolve_symlink(mut path: PathBuf) -> PathBuf {
    for _ in 0..MAX_SYMLINK_DEPTH {
        let Ok(link) = fs::read_link(&path).await else {
            break;
        };
        path = match path.parent() {
            Some(dir) => dir.join(link),
            None => link,
        };
    }
    path
}

/// `create_lock_pid_file`: write `pid <id>\n` to `path`. Failure is not an
/// error: the lock is still taken, only without a PID file.
#[maybe_async::maybe_async]
async fn create_pid_file(path: &Path, mode: u32) -> Option<TempFile> {
    let mut pid_file = TempFile::create(path, mode, SharedRepository::Umask)
        .await
        .ok()?;
    let content = format!("pid {}\n", std::process::id());
    fs::write_all(pid_file.file()?, content.as_bytes())
        .await
        .ok()?;
    pid_file.close().await.ok()?;
    Some(pid_file)
}

/// `read_lock_pid` and the `kill(pid, 0)` check in
/// `unable_to_lock_message`.
#[maybe_async::maybe_async]
async fn read_holder(pid_path: &Path) -> LockHolder {
    let Ok(content) = fs::read(pid_path).await else {
        return LockHolder::Unknown;
    };
    let pid = std::str::from_utf8(&content)
        .ok()
        .and_then(|text| text.trim_end().strip_prefix("pid "))
        .and_then(|digits| digits.parse::<u64>().ok())
        .filter(|&pid| pid > 0);
    pid.map_or(LockHolder::Unknown, process_status)
}

#[cfg(unix)]
fn process_status(pid: u64) -> LockHolder {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return LockHolder::Unknown;
    };
    // SAFETY: signal 0 only checks whether `raw` can be signalled; nothing
    // is sent.
    if unsafe { libc::kill(raw, 0) } == 0 {
        return LockHolder::Running(pid);
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::EPERM) => LockHolder::Running(pid),
        Some(libc::ESRCH) => LockHolder::Stale(pid),
        _ => LockHolder::Unknown,
    }
}

#[cfg(not(unix))]
fn process_status(_pid: u64) -> LockHolder {
    LockHolder::Unknown
}

/// `path` + `infix` + [`LOCK_SUFFIX`], joined as strings, as git does.
fn with_suffix(path: &Path, infix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(infix);
    name.push(LOCK_SUFFIX);
    name.into()
}

/// `strerror(err)`: the system's message without Rust's
/// ` (os error N)` suffix.
fn strerror(error: &io::Error) -> String {
    let text = error.to_string();
    error
        .raw_os_error()
        .and_then(|code| text.strip_suffix(&format!(" (os error {code})")))
        .map_or_else(|| text.clone(), str::to_owned)
}

/// The random spread of each backoff wait (git's `rand() % 500`), seeded
/// from the process ID as git seeds `srand`. Not git's sequence, which
/// does not matter: it only keeps waiting processes from retrying in step.
struct Jitter(u64);

impl Jitter {
    fn new() -> Self {
        Self(u64::from(std::process::id()) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}
