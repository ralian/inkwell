# Git `lockfile`, `tempfile` and `repo_hold_locked_index`

Git changes a file `foo` by creating `foo.lock` with `O_EXCL`, writing the
new contents into it, and renaming it over `foo`. `lockfile.c` takes and
releases that lock, and `tempfile.c` owns the file on disk and removes it if
the process exits first. `repo_hold_locked_index` (`repository.c`) locks the
repository's index file. `rust/inkwell` ports the three in
`inkwell::lockfile` and `inkwell::tempfile`.

A lock is held for as long as its `LockFile` lives, so the place where it is
held is a lexical block. Dropping the `LockFile` without committing it is
`rollback_lock_file`:

```rust
{
    let mut lock = hold_locked_index(&repo)?;
    write_index(lock.file().expect("open after hold"))?;
    lock.commit()?;
} // any early return or `?` above removes index.lock and leaves index alone
```

## Blocking or async

The code is written once with `maybe-async` and built in one of two modes,
picked by a feature of `inkwell-vcs`:

| Feature | Methods | `inkwell::tempfile::File` | Waiting for a busy lock |
|---|---|---|---|
| `sync` (default) | plain functions | `std::fs::File` | `std::thread::sleep` |
| `async` (with `default-features = false`) | `async fn` on tokio | `tokio::fs::File` | `tokio::time::sleep` |

`sync` turns on `maybe-async/is_sync`. If both features are on, `sync` wins
and the crate is blocking. If neither is, the crate does not build. Because
`is_sync` is a feature of `maybe-async` itself, any other crate in the build
that turns it on also makes inkwell blocking.

`Drop` cannot be async, so dropping a lock removes `foo.lock` with a
blocking `std::fs::remove_file` in both modes. The async `close` flushes
tokio's buffered writes, then closes the descriptor.

## API

| Git | Rust |
|---|---|
| `struct lock_file` (locked) | `lockfile::LockFile` |
| `LOCK_INIT`, `is_lock_file_locked` | none: a `LockFile` is always locked |
| `hold_lock_file_for_update_timeout_mode(lk, path, flags, timeout_ms, mode)` | `LockFile::hold(path, &LockOptions)` |
| `hold_lock_file_for_update`, `_timeout`, `_mode` | `LockFile::hold` with the matching `LockOptions` fields |
| `repo_hold_lock_file_for_update*` | `LockFile::hold(path, &LockOptions::for_repository(repo))` |
| `repo_hold_locked_index(repo, lk, flags)` | `lockfile::hold_locked_index(&repo)` |
| `struct repository` (`index_file`, shared perms) and the global `lockfile_pid_enabled` | the `LockRepository` trait, which `repository::Repository` implements |
| `LOCK_NO_DEREF` | `LockOptions::no_deref` |
| `timeout_ms` `0` / `> 0` / `-1` | `Retry::Once` / `Retry::For(Duration)` / `Retry::Forever` |
| `mode` | `LockOptions::mode`, default `0o666` |
| `core.lockfilePid` | `LockOptions::pid_file` |
| `LOCK_DIE_ON_ERROR`, `LOCK_REPORT_ON_ERROR` | the caller handles the `Err(LockError)` |
| `unable_to_lock_message` | `Display` for `LockError` |
| `unable_to_lock_die` | the caller exits with that message |
| `get_lock_file_path` | `LockFile::path` |
| `get_locked_file_path` | `LockFile::locked_path` |
| `get_lock_file_fd`, `get_lock_file_fp`, `fdopen_lock_file` | `LockFile::file`, `None` once closed |
| `close_lock_file_gently` | `LockFile::close` |
| `reopen_lock_file` | `LockFile::reopen` |
| `commit_lock_file` | `LockFile::commit(self)` |
| `commit_lock_file_to` | `LockFile::commit_to(self, path)` |
| `rollback_lock_file` | dropping the `LockFile`, or `LockFile::rollback(self)` to see errors |
| `LOCK_SUFFIX`, `LOCK_PID_INFIX` | `LOCK_SUFFIX`, `LOCK_PID_INFIX` |
| `struct tempfile` | `tempfile::TempFile` |
| `create_tempfile_mode`, `repo_create_tempfile_mode` | `TempFile::create(path, mode, shared)` |
| `mks_tempfile_m` | `TempFile::create_unique(dir, prefix, mode, shared)` |
| `finalize_object_file` (`object-file.c`), without its collision check | `TempFile::persist_new(self, to)`: keeps a file that is already there |
| `register_tempfile` | `TempFile::register` |
| `close_tempfile_gently`, `reopen_tempfile` | `TempFile::close`, `TempFile::reopen` |
| `rename_tempfile` | `TempFile::rename(self, to)` |
| `delete_tempfile` | dropping the `TempFile`, or `TempFile::delete(self)` |
| `core.sharedRepository` value, `calc_shared_perm` | `tempfile::SharedRepository`, `SharedRepository::calc_perm` |
| `adjust_shared_perm` on a file | inside `TempFile::create`; also used for reflogs |

`commit`, `commit_to` and `rollback` take the lock by value, so a lock
cannot be used after it is released. Git's `BUG()` for that case cannot
happen. `reopen` on a file that is still open is the one `BUG()` left, and
it panics.

`LockError` keeps the `io::Error`: `is_held()` is git's `errno == EEXIST`
test. `From<LockError> for io::Error` keeps the error kind and uses the
message as its text.

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| Process killed by a signal | the signal handler from `sigchain` removes every active temporary file | not handled yet: `foo.lock` is left behind |
| `exit()` or `die()` | the `atexit` handler removes them | `std::process::exit` runs no destructors, so callers should return instead. Panics that unwind run `Drop` |
| A forked child exits | `owner` (the PID) keeps a child from removing its parent's files | not ported: nothing in Rust forks without `exec` |
| PID file write fails, or its content is malformed | `warning()` on stderr | silent: the lock has no PID file, or the holder is `Unknown` |
| Holder check on Windows | `kill(pid, 0)` through the MinGW compat layer | always `LockHolder::Unknown` |
| Creating a file on Windows whose old one is still being deleted | "exists", if Windows says that this is the reason for denying access | tries again for about 20 ms, then the original error, "access denied". The reason is not looked up, so a deletion that takes longer also ends the wait for a lock |
| `commit_lock_file_to` | leaves the PID file until rollback or exit | removes it before the rename, as `commit_lock_file` does |
| Making a path absolute | `strbuf_add_absolute_path`, which prefers `$PWD` | `std::path::absolute` (from `getcwd`). Same file, but the spelling can differ when the working directory is reached through a symlink |
| Backoff jitter | `rand()` seeded with the PID | an xorshift seeded with the PID. Same range and spread, not the same sequence |
| `adjust_shared_perm` on directories | sets `g+s` and execute bits | not ported here; it belongs to `path.c` |
| `mks_tempfile_*` (template names) | in `tempfile.c` | `TempFile::create_unique`, with 16 random hex digits instead of `XXXXXX` |

Signal cleanup is the main gap. To close it, port `sigchain` (already at
level 0 of the plan) with a global list of the active `TempFile` paths,
which the handler unlinks. This needs care: a handler may only call
async-signal-safe functions.

Git's `close()` errors are kept. Dropping a `std::fs::File` ignores errors
from `close(2)`, so on Unix `close` takes the raw descriptor and calls
`libc::close` itself. On NFS, a failed write can first show up there.

## Tests

`rust/inkwell/tests/lockfile.rs` runs every test once per mode:

```sh
cargo test -p inkwell-vcs --test lockfile
cargo test -p inkwell-vcs --test lockfile --no-default-features --features async
```

They cover commit and rollback by leaving a block, `rollback`, `commit_to`,
close and reopen, following symbolic links and `no_deref`, retrying until
the lock is free, and giving up after a timeout. They check the PID file's
contents and that it is removed, that a running holder and a dead holder
are reported, that `SharedRepository::Group` adds group bits, and
`hold_locked_index`. The error messages are compared with git's English
strings from `lockfile.c`. A unit test in `src/tempfile.rs` checks
`calc_perm` against `calc_shared_perm`. As with `plan/map.md`, nothing is
compared with the C code at run time: lockfile only makes system calls, so
what can be checked is the files they leave behind. The Windows code
passes `mise run check`, which compiles it.
