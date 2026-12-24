# `struct repository` and the index slice

`inkwell::repository::Repository` joins `read-cache`, `cache-tree`,
`lockfile`, `csum-file`, `odb` and `refs`: it stages files, writes the index
and its tree, and moves a branch to a new commit, without running `git`.

```rust
let repo = Discovered::find(Path::new("."), &env).await?.open().await?; // `plan/setup.md`
let lock = hold_locked_index(&repo).await?;
let mut index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default()).await?;
index.add_file(&repo, b"src/main.rs", &AddFileOptions::default()).await?;
let tree = index.write_tree(&repo, &WriteTreeOptions::default(), None).await?;
index.write_locked(&repo, lock, &WriteOptions::default()).await?;
let commit = NewCommit { tree, parents: vec![parent], author: &author, committer: &committer, encoding: None, message };
commit.write_to_head(&repo, Some(parent), b"commit").await?; // `plan/commit.md`
```

`Repository::open` takes the paths, the hash algorithm and the settings instead
of finding them.

`Repository<O, R>` is generic over its `ObjectStore` and its `RefStore`.
`Repository::open` uses `FileStore` and `FileRefStore`, which are also the
defaults of `O` and `R`; `Repository::with_stores` takes any others. The index
and the work tree are always files.

In Python, `inkwell.repository.Repository` is the one with git's files. It has
the objects and refs, and resolves names of objects (`plan/object-name.md`).
The index can only be used through names such as `:path`.

| Git | Rust |
|---|---|
| `struct repository`: `gitdir`, `index_file`, `worktree`, `objects`, `refs_private` | `Repository`, which implements `ObjectStore`, `RefStore`, `IndexRepository` and `LockRepository` |
| the object checks in `ref_transaction_update` | `RefStore::update_refs` of `Repository` |
| `index_fd`, `index_core`, `index_mem` | `IndexRepository::hash_file` |
| `setup_git_directory` | `inkwell::setup` (`plan/setup.md`), or the caller passes the paths and the hash algorithm |
| reading the configuration | `inkwell::config` (`plan/config.md`). `Discovered::open` passes the result on, or the caller does |
| `GIT_INDEX_FILE` | `Repository::with_index_file` |
| `git_check_attr` | `Repository::attributes` (`plan/convert.md`) |

## Behavior to know about

- **New values of refs are checked first**, before the refs are locked. Each
  object must be readable, and `HEAD` and branches need a commit. If the
  expected old value is wrong too, the error is about the object.
  - Git looks only at the name it is given. `Repository` also refuses a blob for
    a symbolic ref that leads to a branch.
  - Git also parses the object and verifies its ID. `Repository` does neither.
  - `repo.refs()` gives the ref store itself, which checks no objects.
- **`ident` and encodings are not converted**; see `plan/convert.md`. `hash_file`
  fails with `Unsupported` for a file that needs them, and also refuses one
  whose filter is not configured. `refresh` then reports it as needing an update
  if its stat data changed, since it cannot compare the contents.
- **Hashing can run programs**: the filters that `with_conversion` was given.
- **Settings need `with_conversion`**: `core.autocrlf`, `core.eol`,
  `core.safecrlf`, the filters, and the attributes files of the user and the
  system. `Discovered::open` calls it with those of the configuration. A `Repository`
  that is opened with paths does not notice them, and can store other contents
  than git.
- **Submodules.** One with a `.git` cannot be added, and `refresh` reports it
  as changed. Finding its commit needs `.git` files that name another
  directory.
- **Linked work trees and `reftable`** are refused by `Repository::open`:
  `commondir` is not read, and there is no such ref store.
- `core.sharedRepository` and `core.lockfilePid` are taken as unset for the index
  and for objects. Refs and reflogs follow the first, through `FileRefOptions`.
- Files are read into memory. Git streams those past `core.bigFileThreshold`
  into a pack.

## What the slice still lacks

| Component | Missing | Details |
|---|---|---|
| Python | the index; a `Repository` with stores written in Python | `plan/odb.md` |
| `read-cache` | split indexes, expanding sparse indexes, resolve-undo, `core.ignoreCase`, fsmonitor, the untracked cache's contents, threads, `repo_index_has_changes`, `overlay_tree_on_index`, the `post-index-change` hook | `plan/read-cache.md` |
| `cache-tree` | nodes inside sparse directories; a transaction and prefetch around an update | `plan/cache-tree.md` |
| `lockfile`, `tempfile` | cleanup after a signal, shared permissions on directories, the holder check on Windows | `plan/lockfile.md` |
| `csum-file` | the progress meter (out of scope); `core.fsync` is left to the caller | `plan/csum-file.md` |
| `odb` reads | replaced objects, promisor remotes, the multi-pack index, the delta base cache | `plan/odb.md` |
| `odb` writes | shared permissions, compression and `fsync` settings, compatibility IDs, transactions, streaming | `plan/odb.md` |
| `hash` | SHA-1 collision detection for object IDs | `plan/csum-file.md` |
| `attr`, `convert` | `ident`, encodings, writing files | `plan/convert.md` |
| `pathspec`, `dir` | pathspecs from a file, the untracked cache, `core.ignoreCase` | `plan/pathspec.md`, `plan/dir.md` |
| `hook` | running hooks | `plan/commit.md` |

What to do next is decided by the workflows; see "What works today" in
`plan/call_flow.md`. Of the gaps above, SHA1DC and signal cleanup are the ones
that matter for safety. The rest are optional features or only make things
faster.

## Tests

`rust/inkwell/tests/repository.rs` stages files with `Repository` and checks
with the installed `git` that the entries, the tree, `git status` and
`git fsck --strict` agree, for SHA-1 and SHA-256. It commits, compares which new
values are refused with `git update-ref`, and uses stores in memory in place of
git's files. It also covers refreshing, a held lock, and what is refused.
`tests/test_repository.py` tests the Python binding. See `plan/odb.md` for why the `sync` and
`async` suites must not run at the same time.
