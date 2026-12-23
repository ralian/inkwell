//! Behavior of `inkwell::lockfile` against git's `lockfile.c`: the files
//! it creates and removes, the error text of `unable_to_lock_message`, and
//! retries. Each test runs blocking under the `sync` feature and on tokio
//! under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test lockfile
//! cargo test -p inkwell-vcs --test lockfile --no-default-features --features async
//! ```

use std::path::{Path, PathBuf};
use std::time::Duration;

use inkwell::lockfile::{
    LockFile, LockHolder, LockOptions, LockRepository, Retry, hold_locked_index,
};
use inkwell::tempfile::{File, SharedRepository};

/// An empty directory for one test, under Cargo's temporary directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(if cfg!(feature = "sync") {
            "lockfile-sync"
        } else {
            "lockfile-async"
        })
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(feature = "sync")]
fn write(file: &mut File, bytes: &[u8]) {
    std::io::Write::write_all(file, bytes).unwrap();
}

#[cfg(not(feature = "sync"))]
async fn write(file: &mut File, bytes: &[u8]) {
    tokio::io::AsyncWriteExt::write_all(file, bytes)
        .await
        .unwrap();
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    name.into()
}

fn pid_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("~pid.lock");
    name.into()
}

const HELD_BY_UNKNOWN: &str =
    "Another git process seems to be running in this repository, or the lock file may be stale";

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn commit_replaces_the_file() {
    let dir = scratch("commit");
    let target = dir.join("config");
    std::fs::write(&target, b"old").unwrap();
    {
        let mut lock = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap();
        assert_eq!(lock.path(), lock_path(&target));
        assert_eq!(lock.locked_path(), target);
        assert_eq!(read(&target), b"old");
        write(lock.file().unwrap(), b"new").await;
        lock.commit().await.unwrap();
    }
    assert_eq!(read(&target), b"new");
    assert!(!lock_path(&target).exists());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn leaving_the_block_rolls_back() {
    let dir = scratch("drop");
    let target = dir.join("config");
    std::fs::write(&target, b"old").unwrap();
    {
        let mut lock = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap();
        write(lock.file().unwrap(), b"new").await;
        assert!(lock_path(&target).exists());
    }
    assert_eq!(read(&target), b"old");
    assert!(!lock_path(&target).exists());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn rollback_removes_the_lock() {
    let dir = scratch("rollback");
    let target = dir.join("index");
    {
        let lock = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap();
        lock.rollback().await.unwrap();
    }
    assert!(!target.exists());
    assert!(!lock_path(&target).exists());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn a_held_lock_cannot_be_taken_again() {
    let dir = scratch("held");
    let target = dir.join("HEAD");
    {
        let _lock = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap();
        let err = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap_err();
        assert!(err.is_held());
        assert_eq!(err.holder(), LockHolder::Unknown);
        assert_eq!(
            err.to_string(),
            format!(
                "Unable to create '{}': File exists.\n\n{HELD_BY_UNKNOWN}",
                lock_path(&target).display()
            )
        );
    }
    let lock = LockFile::hold(&target, &LockOptions::default()).await;
    assert!(lock.is_ok(), "released when the first lock left its block");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn other_errors_name_the_lock_path() {
    let dir = scratch("missing-dir");
    let target = dir.join("no-such-dir").join("file");
    let err = LockFile::hold(&target, &LockOptions::default())
        .await
        .unwrap_err();
    assert!(!err.is_held());
    assert_eq!(
        err.to_string(),
        format!(
            "Unable to create '{}.lock': No such file or directory",
            target.display()
        )
    );
}

#[cfg(unix)]
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn pid_file_names_the_holder() {
    let dir = scratch("pid");
    let target = dir.join("index");
    let options = LockOptions {
        pid_file: true,
        ..LockOptions::default()
    };
    let me = std::process::id();
    {
        let lock = LockFile::hold(&target, &options).await.unwrap();
        assert_eq!(read(&pid_path(&target)), format!("pid {me}\n").as_bytes());
        let err = LockFile::hold(&target, &options).await.unwrap_err();
        assert_eq!(err.holder(), LockHolder::Running(u64::from(me)));
        assert!(err.to_string().ends_with(&format!(
            "Lock may be held by process {me}; if no git process is running, \
             the lock file may be stale (PIDs can be reused)"
        )));
        lock.commit().await.unwrap();
    }
    assert!(!pid_path(&target).exists());
    assert!(!lock_path(&target).exists());
}

#[cfg(unix)]
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn a_dead_holder_is_reported_stale() {
    let dir = scratch("stale");
    let target = dir.join("index");
    let mut child = std::process::Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    let dead = child.id();
    std::fs::write(lock_path(&target), b"").unwrap();
    std::fs::write(pid_path(&target), format!("pid {dead}\n")).unwrap();

    let err = LockFile::hold(&target, &LockOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.holder(), LockHolder::Stale(u64::from(dead)));
    assert!(err.to_string().ends_with(&format!(
        "Lock was held by process {dead}, which is no longer running; \
         the lock file appears to be stale"
    )));

    std::fs::write(pid_path(&target), b"pid nonsense\n").unwrap();
    let err = LockFile::hold(&target, &LockOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.holder(), LockHolder::Unknown);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn retry_gives_up_after_the_timeout() {
    let dir = scratch("timeout");
    let target = dir.join("packed-refs");
    let _lock = LockFile::hold(&target, &LockOptions::default())
        .await
        .unwrap();
    let options = LockOptions {
        retry: Retry::For(Duration::from_millis(50)),
        ..LockOptions::default()
    };
    let started = std::time::Instant::now();
    let err = LockFile::hold(&target, &options).await.unwrap_err();
    assert!(err.is_held());
    assert!(started.elapsed() >= Duration::from_millis(50));
}

#[cfg(feature = "sync")]
#[test]
fn retry_waits_for_release() {
    let dir = scratch("retry");
    let target = dir.join("packed-refs");
    let lock = LockFile::hold(&target, &LockOptions::default()).unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(lock);
    });
    let options = LockOptions {
        retry: Retry::Forever,
        ..LockOptions::default()
    };
    LockFile::hold(&target, &options).unwrap();
    releaser.join().unwrap();
}

#[cfg(not(feature = "sync"))]
#[tokio::test]
async fn retry_waits_for_release() {
    let dir = scratch("retry");
    let target = dir.join("packed-refs");
    let lock = LockFile::hold(&target, &LockOptions::default())
        .await
        .unwrap();
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(lock);
    });
    let options = LockOptions {
        retry: Retry::Forever,
        ..LockOptions::default()
    };
    LockFile::hold(&target, &options).await.unwrap();
    releaser.await.unwrap();
}

#[cfg(unix)]
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn symbolic_links_are_followed_unless_no_deref() {
    let dir = scratch("symlink");
    let real = dir.join("real");
    let link = dir.join("link");
    std::fs::write(&real, b"old").unwrap();
    std::os::unix::fs::symlink("real", &link).unwrap();
    {
        let mut lock = LockFile::hold(&link, &LockOptions::default())
            .await
            .unwrap();
        assert_eq!(lock.path(), lock_path(&real));
        write(lock.file().unwrap(), b"through the link").await;
        lock.commit().await.unwrap();
    }
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(read(&real), b"through the link");

    let options = LockOptions {
        no_deref: true,
        ..LockOptions::default()
    };
    {
        let mut lock = LockFile::hold(&link, &options).await.unwrap();
        assert_eq!(lock.path(), lock_path(&link));
        write(lock.file().unwrap(), b"replaces the link").await;
        lock.commit().await.unwrap();
    }
    assert!(!link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(read(&link), b"replaces the link");
    assert_eq!(read(&real), b"through the link");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn close_then_reopen_truncates() {
    let dir = scratch("reopen");
    let target = dir.join("config");
    {
        let mut lock = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap();
        write(lock.file().unwrap(), b"first draft").await;
        lock.close().await.unwrap();
        assert!(lock.file().is_none());
        assert_eq!(read(&lock_path(&target)), b"first draft");
        let file = lock.reopen().await.unwrap();
        write(file, b"final").await;
        lock.commit().await.unwrap();
    }
    assert_eq!(read(&target), b"final");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn commit_to_renames_elsewhere() {
    let dir = scratch("commit-to");
    let target = dir.join("index");
    let elsewhere = dir.join("index.new");
    {
        let mut lock = LockFile::hold(&target, &LockOptions::default())
            .await
            .unwrap();
        write(lock.file().unwrap(), b"DIRC").await;
        lock.commit_to(&elsewhere).await.unwrap();
    }
    assert!(!target.exists());
    assert!(!lock_path(&target).exists());
    assert_eq!(read(&elsewhere), b"DIRC");
}

#[cfg(unix)]
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn shared_repository_adds_group_bits() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("shared");
    let target = dir.join("index");
    let options = LockOptions {
        shared: SharedRepository::Group,
        ..LockOptions::default()
    };
    let lock = LockFile::hold(&target, &options).await.unwrap();
    let mode = std::fs::metadata(lock.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o660, 0o660);
}

struct Repo {
    index: PathBuf,
}

impl LockRepository for Repo {
    fn index_file(&self) -> &Path {
        &self.index
    }

    fn shared_repository(&self) -> SharedRepository {
        SharedRepository::Umask
    }

    fn lockfile_pid(&self) -> bool {
        true
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn hold_locked_index_locks_the_index_file() {
    let dir = scratch("index");
    let repo = Repo {
        index: dir.join("index"),
    };
    {
        let lock = hold_locked_index(&repo).await.unwrap();
        assert_eq!(lock.path(), lock_path(&repo.index));
        assert!(pid_path(&repo.index).exists());
        let second = hold_locked_index(&repo).await;
        assert!(second.unwrap_err().is_held());
    }
    assert!(!lock_path(&repo.index).exists());
    assert!(!pid_path(&repo.index).exists());
}
