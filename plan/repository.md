# `struct repository` and the index slice

`inkwell::repository::Repository` joins `read-cache`, `cache-tree`,
`lockfile`, `csum-file` and `odb`: it stages files, writes the index and
writes its tree in a repository on disk, without running `git`.

```rust
let repo = Repository::open(git_dir, worktree, HashAlgo::Sha1, IndexConfig::default()).await?;
let lock = hold_locked_index(&repo).await?;
let mut index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default()).await?;
index.add_file(&repo, b"src/main.rs", &AddFileOptions::default()).await?;
let tree = index.write_tree(&repo, &WriteTreeOptions::default(), None).await?;
index.write_locked(&repo, lock, &WriteOptions::default()).await?;
```

| Git | Rust |
|---|---|
| `struct repository`: `gitdir`, `index_file`, `worktree`, `objects` | `Repository`, which implements `ObjectStore`, `IndexRepository` and `LockRepository` |
| `index_fd`, `index_core`, `index_mem` | `IndexRepository::hash_file` |
| `setup_git_directory`, reading the configuration | the caller passes the paths, the hash algorithm and `IndexConfig` |

## Behavior to know about

- **Contents are not converted.** `convert` and `attr` are not ported yet; see
  `plan/convert.md`.
  `hash_file` fails with `Unsupported` if `info/attributes`, or a
  `.gitattributes` in the work tree from the top down to the file, exists,
  even if none of its lines apply. `refresh` then reports a file whose stat
  data changed as needing an update, since it cannot compare the contents.
- **Some conversions are not noticed.** `core.autocrlf`, the file named by
  `core.attributesFile` (by default `~/.config/git/attributes`), the system's
  `gitattributes`, and a `.gitattributes` that is in the index but not in the
  work tree must not apply. If one does, the stored contents differ from
  git's.
- **Submodules.** One with a `.git` cannot be added, and `refresh` reports it
  as changed. Finding its commit needs `refs`.
- **Linked work trees** cannot be opened: `commondir` is not read.
- `core.sharedRepository` and `core.lockfilePid` are taken as unset.
- Files are read into memory. Git streams those past `core.bigFileThreshold`
  into a pack.

## What the slice still lacks

| Component | Missing | Details |
|---|---|---|
| Python | bindings for the index and `Repository` | |
| `read-cache` | split indexes, expanding sparse indexes, resolve-undo, `core.ignoreCase`, fsmonitor, the untracked cache's contents, threads, `repo_index_has_changes`, `add_files_to_cache`, `overlay_tree_on_index`, the `post-index-change` hook | `plan/read-cache.md` |
| `cache-tree` | nodes inside sparse directories; a transaction and prefetch around an update | `plan/cache-tree.md` |
| `lockfile`, `tempfile` | cleanup after a signal, shared permissions on directories, the holder check on Windows | `plan/lockfile.md` |
| `csum-file` | the progress meter (out of scope); `core.fsync` is left to the caller | `plan/csum-file.md` |
| `odb` reads | replaced objects, promisor remotes, the multi-pack index, the delta base cache | `plan/odb.md` |
| `odb` writes | shared permissions, compression and `fsync` settings, compatibility IDs, transactions, streaming | `plan/odb.md` |
| `hash` | SHA-1 collision detection for object IDs | `plan/csum-file.md` |
| `attr`, `convert` | line endings, filters with Git LFS, `ident`, encodings | `plan/convert.md` |
| `Repository` | a `RefStore`, and checking that new values exist; being generic over its stores instead of naming `FileStore` | `plan/refs.md`, `plan/odb.md` |

What to do next is decided by the workflows; see "What works today" in
`plan/call_flow.md`. Of the gaps above, SHA1DC and signal cleanup are the ones
that matter for safety. The rest are optional features or only make things
faster.

## Tests

`rust/inkwell/tests/repository.rs` stages files with `Repository` and checks
with the installed `git` that the entries, the tree, `git status` and
`git fsck --strict` agree, for SHA-1 and SHA-256. It also covers refreshing,
a held lock, and what is refused. See `plan/odb.md` for why the `sync` and
`async` suites must not run at the same time.
