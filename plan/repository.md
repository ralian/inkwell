# `struct repository` and the index slice

`inkwell::repository::Repository` joins `read-cache`, `cache-tree`,
`lockfile`, `csum-file`, `odb` and `refs`: it stages files, writes the index
and its tree, and moves a branch to a new commit, without running `git`.

```rust
let repo = Repository::open(git_dir, worktree, HashAlgo::Sha1, IndexConfig::default(), FileRefOptions::default()).await?;
let lock = hold_locked_index(&repo).await?;
let mut index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default()).await?;
index.add_file(&repo, b"src/main.rs", &AddFileOptions::default()).await?;
let tree = index.write_tree(&repo, &WriteTreeOptions::default(), None).await?;
index.write_locked(&repo, lock, &WriteOptions::default()).await?;
let commit = repo.write_object(ObjectType::Commit, &text).await?; // formatted by the caller
let update = RefUpdate::new("HEAD", Change::Set(RefValue::Id(commit)), Some(log));
repo.update_refs(&[update.expecting(Expected::Value(RefValue::Id(parent)))]).await?;
```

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
| reading the configuration | `inkwell::config` (`plan/config.md`); the caller passes the result |

## Behavior to know about

- **New values of refs are checked first**, before the refs are locked. Each
  object must be readable, and `HEAD` and branches need a commit. If the
  expected old value is wrong too, the error is about the object.
  - Git looks only at the name it is given. `Repository` also refuses a blob for
    a symbolic ref that leads to a branch.
  - Git also parses the object and verifies its ID. `Repository` does neither.
  - `repo.refs()` gives the ref store itself, which checks no objects.
- **Contents are not converted.** `convert` and `attr` are not ported yet; see
  `plan/convert.md`. `hash_file` fails with `Unsupported` where git might store
  something else:
  - `info/attributes`, or a `.gitattributes` from the top down to the file, in
    the work tree or the index, exists, even if none of its lines apply.
  - `core.autocrlf` is on, and the file has a CRLF and does not look binary, or
    `core.safecrlf` is `true` and it has any line break.
  - The user's or the system's attributes file is not empty, or `attr.tree` is
    set.

  `refresh` then reports a file whose stat data changed as needing an update,
  since it cannot compare the contents.
- **The last two need `with_conversion`**, which `Discovered::open` calls with
  the settings from the configuration. A `Repository` that is opened with paths
  does not notice them, and can store other contents than git.
- **Submodules.** One with a `.git` cannot be added, and `refresh` reports it
  as changed. Finding its commit needs `.git` files that name another
  directory.
- **Linked work trees and `reftable`** are refused by `Repository::open`:
  `commondir` is not read, and there is no such ref store.
- `core.sharedRepository` and `core.lockfilePid` are taken as unset.
- Files are read into memory. Git streams those past `core.bigFileThreshold`
  into a pack.

## What the slice still lacks

| Component | Missing | Details |
|---|---|---|
| Python | the index; a `Repository` with stores written in Python | `plan/odb.md` |
| `read-cache` | split indexes, expanding sparse indexes, resolve-undo, `core.ignoreCase`, fsmonitor, the untracked cache's contents, threads, `repo_index_has_changes`, `add_files_to_cache`, `overlay_tree_on_index`, the `post-index-change` hook | `plan/read-cache.md` |
| `cache-tree` | nodes inside sparse directories; a transaction and prefetch around an update | `plan/cache-tree.md` |
| `lockfile`, `tempfile` | cleanup after a signal, shared permissions on directories, the holder check on Windows | `plan/lockfile.md` |
| `csum-file` | the progress meter (out of scope); `core.fsync` is left to the caller | `plan/csum-file.md` |
| `odb` reads | replaced objects, promisor remotes, the multi-pack index, the delta base cache | `plan/odb.md` |
| `odb` writes | shared permissions, compression and `fsync` settings, compatibility IDs, transactions, streaming | `plan/odb.md` |
| `hash` | SHA-1 collision detection for object IDs | `plan/csum-file.md` |
| `attr`, `convert` | line endings, filters with Git LFS, `ident`, encodings | `plan/convert.md` |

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
