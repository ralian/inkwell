//! Temporary files that are removed unless they are renamed into place,
//! from git's `tempfile.c` and `tempfile.h`.
//!
//! A [`TempFile`] owns a path on disk. Dropping it closes the file and
//! removes the path; [`TempFile::rename`] moves it into place and gives up
//! that ownership. This replaces git's `tempfile_list` and its `atexit`
//! handler for every exit that runs destructors. Signals, `abort` and
//! `std::process::exit` run no destructors, so a temporary file can be
//! left behind where git would have removed it; `plan/lockfile.md` lists
//! the cases.
//!
//! Only what [`crate::lockfile`], [`crate::odb`] and [`crate::refs`] need is
//! ported:
//! `create_tempfile_mode`, `register_tempfile`, `close_tempfile_gently`,
//! `reopen_tempfile`, `rename_tempfile` and `delete_tempfile`, and
//! [`TempFile::create_unique`] for the `mks_tempfile_*` family (random
//! names from a template).
//!
//! With the `sync` feature (the default) the methods block and [`File`] is
//! [`std::fs::File`]. With `async` instead they are `async fn`s on tokio and
//! [`File`] is `tokio::fs::File`.

use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};

pub use fs::File;

/// How many times Windows retries `CREATE_NEW` while a name is pending deletion.
#[cfg(windows)]
const CREATE_NEW_TRIES: usize = 20;

/// Windows `CreateFile` with `CREATE_NEW` fails with access denied while the
/// name is pending deletion, and metadata can already say it is gone.
///
/// Returns the error if it is worth trying again. It can also be a real denial,
/// so if trying again does not help, the caller must report this error, and not
/// that the file exists: a lock would seem to be held by someone.
#[cfg(any(windows, test))]
fn windows_create_new_error(path: &Path, error: io::Error) -> io::Result<io::Error> {
    if error.kind() != io::ErrorKind::PermissionDenied {
        return Err(error);
    }
    if path.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(error)
}

/// `core.sharedRepository`: extra permission bits given to files the
/// repository creates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SharedRepository {
    /// `umask` or `false`: leave the mode the process umask gave.
    #[default]
    Umask,
    /// `group` or `true`: add `0660`.
    Group,
    /// `all`, `world` or `everybody`: add `0664`.
    Everybody,
    /// An octal mode such as `0640`: set exactly these bits. Git stores it
    /// as the negated mode.
    Exact(u32),
}

impl SharedRepository {
    /// `calc_shared_perm`: the mode a file with `mode` should get.
    ///
    /// * `mode`: the file's current `st_mode`.
    ///
    /// Write bits are only added if the owner can write, and execute bits
    /// follow the read bits if the owner can execute.
    pub fn calc_perm(self, mode: u32) -> u32 {
        let mut tweak = match self {
            Self::Umask => return mode,
            Self::Group => 0o660,
            Self::Everybody => 0o664,
            Self::Exact(bits) => bits,
        };
        if mode & 0o200 == 0 {
            tweak &= !0o222;
        }
        if mode & 0o100 != 0 {
            tweak |= (tweak & 0o444) >> 2;
        }
        match self {
            Self::Exact(_) => (mode & !0o777) | tweak,
            _ => mode | tweak,
        }
    }
}

/// How many names [`TempFile::create_unique`] tries.
const UNIQUE_ATTEMPTS: u64 = 1 << 14;

/// A file that is removed when dropped, unless it was renamed into place.
#[derive(Debug)]
pub struct TempFile {
    path: PathBuf,
    file: Option<File>,
    armed: bool,
}

#[maybe_async::maybe_async]
impl TempFile {
    /// `create_tempfile_mode`: create `path`, which must not exist, open
    /// for reading and writing.
    ///
    /// * `path`: the file to create; made absolute against the current
    ///   directory, so later changes of directory do not move it.
    /// * `mode`: permission bits before the umask, usually `0o666`.
    /// * `shared`: `core.sharedRepository`, applied after creation.
    ///
    /// Fails with [`io::ErrorKind::AlreadyExists`] if `path` exists. If the
    /// permissions cannot be adjusted, the file is removed again.
    pub async fn create(path: &Path, mode: u32, shared: SharedRepository) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let file = fs::create_new(&path, mode).await?;
        let tempfile = Self {
            path,
            file: Some(file),
            armed: true,
        };
        adjust_shared_perm(&tempfile.path, shared).await?;
        Ok(tempfile)
    }

    /// `mks_tempfile_m`: create a file with a random name.
    ///
    /// * `dir`: the directory to create it in, which must exist.
    /// * `prefix`: the start of the name; 16 hex digits follow.
    /// * `mode`: permission bits before the umask.
    /// * `shared`: `core.sharedRepository`, applied after creation.
    pub async fn create_unique(
        dir: &Path,
        prefix: &str,
        mode: u32,
        shared: SharedRepository,
    ) -> io::Result<Self> {
        let random = RandomState::new();
        for attempt in 0..UNIQUE_ATTEMPTS {
            let path = dir.join(format!("{prefix}{:016x}", random.hash_one(attempt)));
            match Self::create(&path, mode, shared).await {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                result => return result,
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// `finalize_object_file`, without its collision check: close the file
    /// and move it to `to`. A file that is already there is kept and this
    /// one is removed.
    ///
    /// * `to`: the destination, on the same file system.
    ///
    /// File systems without hard links get a rename, which could replace a
    /// file that appears at the same moment.
    pub async fn persist_new(mut self, to: &Path) -> io::Result<()> {
        self.close().await?;
        match fs::hard_link(&self.path, to).await {
            Ok(()) => self.delete().await,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self.delete().await,
            Err(_) if fs::symlink_metadata(to).await.is_ok() => self.delete().await,
            Err(_) => self.rename(to).await,
        }
    }

    /// `close_tempfile_gently`: close the file but keep it on disk and
    /// owned. Does nothing if it is already closed.
    ///
    /// The file stays owned on failure, so dropping it still removes it.
    pub async fn close(&mut self) -> io::Result<()> {
        match self.file.take() {
            Some(file) => fs::close(file).await,
            None => Ok(()),
        }
    }

    /// `reopen_tempfile`: open a closed file again for writing, truncated.
    ///
    /// # Panics
    ///
    /// If the file is still open.
    pub async fn reopen(&mut self) -> io::Result<&mut File> {
        assert!(
            self.file.is_none(),
            "reopen called for an open temporary file"
        );
        let file = fs::open_truncate(&self.path).await?;
        Ok(self.file.insert(file))
    }

    /// `rename_tempfile`: close the file and rename it to `to`, which then
    /// is no longer removed.
    ///
    /// * `to`: the destination, on the same file system.
    ///
    /// On failure the temporary file is removed and the error from closing
    /// or renaming is returned.
    pub async fn rename(mut self, to: &Path) -> io::Result<()> {
        self.close().await?;
        fs::rename(&self.path, to).await?;
        self.armed = false;
        Ok(())
    }

    /// `delete_tempfile`: close and remove the file, reporting errors that
    /// dropping it would ignore. A file that is already gone is not an
    /// error.
    pub async fn delete(mut self) -> io::Result<()> {
        self.armed = false;
        let closed = self.close().await;
        let removed = match fs::remove_file(&self.path).await {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
        closed.and(removed)
    }
}

impl TempFile {
    /// `register_tempfile`: take ownership of `path`, which something else
    /// already created and closed, so that it is removed on drop.
    ///
    /// * `path`: the file; made absolute against the current directory.
    pub fn register(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: std::path::absolute(path)?,
            file: None,
            armed: true,
        })
    }

    /// `get_tempfile_path`: the absolute path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `get_tempfile_fd`: the open file, or `None` after
    /// [`TempFile::close`].
    pub fn file(&mut self) -> Option<&mut File> {
        self.file.as_mut()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            drop(self.file.take());
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `adjust_shared_perm` for a regular file. The directory case belongs to
/// `path.c` and is not ported here.
#[maybe_async::maybe_async]
pub(crate) async fn adjust_shared_perm(path: &Path, shared: SharedRepository) -> io::Result<()> {
    if shared == SharedRepository::Umask {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        const S_IFMT: u32 = 0o170000;
        let old = fs::metadata(path).await?.permissions().mode();
        let new = shared.calc_perm(old);
        if (old ^ new) & !S_IFMT != 0 {
            let perms = std::fs::Permissions::from_mode(new & !S_IFMT);
            fs::set_permissions(path, perms).await?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Closes `file` and reports the error from `close(2)`, which dropping a
/// [`std::fs::File`] ignores. On NFS that is where a failed write shows up.
fn close_std(file: std::fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::IntoRawFd;
        let fd = file.into_raw_fd();
        // SAFETY: `into_raw_fd` gave us sole ownership of `fd`, and it is
        // closed exactly once, here.
        if unsafe { libc::close(fd) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        drop(file);
        Ok(())
    }
}

/// The file-system calls, blocking or on tokio, behind one set of names
/// so that the `maybe_async` code above is written once.
#[cfg(feature = "sync")]
pub(crate) mod fs {
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    pub use std::fs::File;

    /// `open(O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, mode)`.
    pub fn create_new(path: &Path, mode: u32) -> io::Result<File> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        #[cfg(not(unix))]
        let _ = mode;
        #[cfg(not(windows))]
        {
            options.open(path)
        }
        #[cfg(windows)]
        {
            let mut tries = 0;
            loop {
                let error = match options.open(path) {
                    Ok(file) => return Ok(file),
                    Err(error) => super::windows_create_new_error(path, error)?,
                };
                tries += 1;
                if tries == super::CREATE_NEW_TRIES {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// `open(O_WRONLY | O_TRUNC)`.
    pub fn open_truncate(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
    }

    pub fn close(file: File) -> io::Result<()> {
        super::close_std(file)
    }

    pub fn write_all(file: &mut File, bytes: &[u8]) -> io::Result<()> {
        io::Write::write_all(file, bytes)
    }

    pub fn read(path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    pub fn read_link(path: &Path) -> io::Result<PathBuf> {
        std::fs::read_link(path)
    }

    #[cfg(unix)]
    pub fn symlink(target: &Path, path: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, path)
    }

    /// Git for Windows makes these only with special rights.
    #[cfg(not(unix))]
    pub fn symlink(_target: &Path, _path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    pub fn remove_file(path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    pub fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::hard_link(from, to)
    }

    pub fn create_dir(path: &Path) -> io::Result<()> {
        std::fs::create_dir(path)
    }

    pub fn remove_dir(path: &Path) -> io::Result<()> {
        std::fs::remove_dir(path)
    }

    /// `open(O_WRONLY | O_APPEND)`, with `O_CREAT` if `create`.
    pub fn open_append(path: &Path, create: bool) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .append(true)
            .create(create)
            .open(path)
    }

    pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    /// The names of the entries of a directory.
    pub fn file_names(dir: &Path) -> io::Result<Vec<OsString>> {
        std::fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    }

    /// The names and types of the entries of a directory. Symbolic links are
    /// not followed.
    pub fn entries(dir: &Path) -> io::Result<Vec<(OsString, std::fs::FileType)>> {
        std::fs::read_dir(dir)?
            .map(|entry| entry.and_then(|entry| Ok((entry.file_name(), entry.file_type()?))))
            .collect()
    }

    /// Opens `path` for reading, for blocking use such as mapping it.
    pub fn open_std(path: &Path) -> io::Result<std::fs::File> {
        File::open(path)
    }

    /// Opens `path`, then reads its metadata and contents from that one
    /// descriptor, so that both are of the same file.
    pub fn read_with_metadata(path: &Path) -> io::Result<(std::fs::Metadata, Vec<u8>)> {
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        let mut data = Vec::with_capacity(metadata.len() as usize);
        io::Read::read_to_end(&mut file, &mut data)?;
        Ok((metadata, data))
    }

    pub fn symlink_metadata(path: &Path) -> io::Result<std::fs::Metadata> {
        std::fs::symlink_metadata(path)
    }

    pub fn metadata(path: &Path) -> io::Result<std::fs::Metadata> {
        std::fs::metadata(path)
    }

    #[cfg(unix)]
    pub fn set_permissions(path: &Path, perms: std::fs::Permissions) -> io::Result<()> {
        std::fs::set_permissions(path, perms)
    }

    pub fn sleep(duration: Duration) {
        std::thread::sleep(duration)
    }
}

#[cfg(not(feature = "sync"))]
pub(crate) mod fs {
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    pub use tokio::fs::File;

    /// `open(O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, mode)`.
    pub async fn create_new(path: &Path, mode: u32) -> io::Result<File> {
        let mut options = tokio::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        options.mode(mode);
        #[cfg(not(unix))]
        let _ = mode;
        #[cfg(not(windows))]
        {
            options.open(path).await
        }
        #[cfg(windows)]
        {
            let mut tries = 0;
            loop {
                let error = match options.open(path).await {
                    Ok(file) => return Ok(file),
                    Err(error) => super::windows_create_new_error(path, error)?,
                };
                tries += 1;
                if tries == super::CREATE_NEW_TRIES {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    }

    /// `open(O_WRONLY | O_TRUNC)`.
    pub async fn open_truncate(path: &Path) -> io::Result<File> {
        tokio::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .await
    }

    /// Waits for buffered writes, then closes the file.
    pub async fn close(mut file: File) -> io::Result<()> {
        file.flush().await?;
        super::close_std(file.into_std().await)
    }

    pub async fn write_all(file: &mut File, bytes: &[u8]) -> io::Result<()> {
        file.write_all(bytes).await
    }

    pub async fn read(path: &Path) -> io::Result<Vec<u8>> {
        tokio::fs::read(path).await
    }

    pub async fn read_link(path: &Path) -> io::Result<PathBuf> {
        tokio::fs::read_link(path).await
    }

    #[cfg(unix)]
    pub async fn symlink(target: &Path, path: &Path) -> io::Result<()> {
        tokio::fs::symlink(target, path).await
    }

    /// Git for Windows makes these only with special rights.
    #[cfg(not(unix))]
    pub async fn symlink(_target: &Path, _path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub async fn rename(from: &Path, to: &Path) -> io::Result<()> {
        tokio::fs::rename(from, to).await
    }

    pub async fn remove_file(path: &Path) -> io::Result<()> {
        tokio::fs::remove_file(path).await
    }

    pub async fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
        tokio::fs::hard_link(from, to).await
    }

    pub async fn create_dir(path: &Path) -> io::Result<()> {
        tokio::fs::create_dir(path).await
    }

    pub async fn remove_dir(path: &Path) -> io::Result<()> {
        tokio::fs::remove_dir(path).await
    }

    /// `open(O_WRONLY | O_APPEND)`, with `O_CREAT` if `create`.
    pub async fn open_append(path: &Path, create: bool) -> io::Result<File> {
        tokio::fs::OpenOptions::new()
            .append(true)
            .create(create)
            .open(path)
            .await
    }

    pub async fn canonicalize(path: &Path) -> io::Result<PathBuf> {
        tokio::fs::canonicalize(path).await
    }

    /// The names of the entries of a directory.
    pub async fn file_names(dir: &Path) -> io::Result<Vec<OsString>> {
        let mut entries = tokio::fs::read_dir(dir).await?;
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            names.push(entry.file_name());
        }
        Ok(names)
    }

    /// The names and types of the entries of a directory. Symbolic links are
    /// not followed.
    pub async fn entries(dir: &Path) -> io::Result<Vec<(OsString, std::fs::FileType)>> {
        let mut entries = tokio::fs::read_dir(dir).await?;
        let mut found = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            found.push((entry.file_name(), entry.file_type().await?));
        }
        Ok(found)
    }

    /// Opens `path` for reading, for blocking use such as mapping it.
    pub async fn open_std(path: &Path) -> io::Result<std::fs::File> {
        Ok(File::open(path).await?.into_std().await)
    }

    /// Opens `path`, then reads its metadata and contents from that one
    /// descriptor, so that both are of the same file.
    pub async fn read_with_metadata(path: &Path) -> io::Result<(std::fs::Metadata, Vec<u8>)> {
        let mut file = File::open(path).await?;
        let metadata = file.metadata().await?;
        let mut data = Vec::with_capacity(metadata.len() as usize);
        tokio::io::AsyncReadExt::read_to_end(&mut file, &mut data).await?;
        Ok((metadata, data))
    }

    pub async fn symlink_metadata(path: &Path) -> io::Result<std::fs::Metadata> {
        tokio::fs::symlink_metadata(path).await
    }

    pub async fn metadata(path: &Path) -> io::Result<std::fs::Metadata> {
        tokio::fs::metadata(path).await
    }

    #[cfg(unix)]
    pub async fn set_permissions(path: &Path, perms: std::fs::Permissions) -> io::Result<()> {
        tokio::fs::set_permissions(path, perms).await
    }

    pub async fn sleep(duration: Duration) {
        tokio::time::sleep(duration).await
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::Path;

    use super::{SharedRepository, windows_create_new_error};

    #[test]
    fn calc_perm_matches_calc_shared_perm() {
        assert_eq!(SharedRepository::Umask.calc_perm(0o100644), 0o100644);
        assert_eq!(SharedRepository::Group.calc_perm(0o100644), 0o100664);
        assert_eq!(SharedRepository::Group.calc_perm(0o100444), 0o100444);
        assert_eq!(SharedRepository::Group.calc_perm(0o100755), 0o100775);
        assert_eq!(SharedRepository::Everybody.calc_perm(0o100600), 0o100664);
        assert_eq!(SharedRepository::Exact(0o640).calc_perm(0o100666), 0o100640);
        assert_eq!(SharedRepository::Exact(0o640).calc_perm(0o100755), 0o100750);
        assert_eq!(SharedRepository::Exact(0o660).calc_perm(0o100444), 0o100440);
    }

    #[test]
    fn denied_access_is_not_an_existing_file() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let missing = here.join("missing");
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);

        let again = windows_create_new_error(&missing, denied()).unwrap();
        assert_eq!(again.kind(), io::ErrorKind::PermissionDenied);
        let exists = windows_create_new_error(here, denied()).unwrap_err();
        assert_eq!(exists.kind(), io::ErrorKind::AlreadyExists);
        let other = io::ErrorKind::NotFound.into();
        let other = windows_create_new_error(&missing, other).unwrap_err();
        assert_eq!(other.kind(), io::ErrorKind::NotFound);
    }
}
