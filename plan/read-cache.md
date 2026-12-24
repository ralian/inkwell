# Git `read-cache`

`read-cache.c` is the index: the sorted list of paths that `git add` fills
and `git commit` turns into trees. It reads and writes `.git/index`, finds,
adds and removes entries, and decides from `lstat` data whether a file still
matches its entry. `rust/inkwell` ports it in `inkwell::read_cache`, with
the pieces of other components it cannot do without:

| Rust module | Git |
|---|---|
| `inkwell::read_cache` | `read-cache.c`, `read-cache-ll.h`, `read-cache.h` |
| `inkwell::statinfo` | `statinfo.c`, except `struct stat_validity` |
| `inkwell::verify_path` | `verify_path` from `read-cache.c`; `is_ntfs_dotgit`, `is_ntfs_dotgitmodules` from `path.c`; `is_hfs_dotgit`, `is_hfs_dotgitmodules` from `utf8.c` |
| `inkwell::odb` | the `ObjectStore` trait and `hash_object_file`; the store is described in `plan/odb.md` |

```rust
let mut index = IndexState::read(HashAlgo::Sha1, &repo.index_file(), &ReadOptions::default()).await?;
let lock = hold_locked_index(&repo).await?;
index.add_file(&repo, b"src/main.rs", &AddFileOptions::default()).await?;
index.write_locked(&repo, lock, &WriteOptions::default()).await?;
```

Like `lockfile`, it is written once with `maybe-async`; see
`plan/lockfile.md`.

## What the caller supplies

Git reaches the object database, the work tree and the configuration
through `the_repository`. Here they are traits. `repository::Repository`
implements all three for a repository on disk, within the limits in
`plan/repository.md`:

| Trait | Stands for |
|---|---|
| `odb::ObjectStore` | `odb_has_object`, `odb_read_object`, `odb_write_object`, the hash algorithm, `repo_has_promisor_remote`, `lookup_replace_object` |
| `read_cache::IndexRepository` | `index_fd` (`hash_file`, including `convert_to_git`, which can need the index for its attributes and old blobs), `repo_resolve_gitlink_ref`, the work tree's path, and `IndexConfig` |
| `lockfile::LockRepository` | the index's path and shared permissions, for the methods that take the lock |

`IndexConfig` holds the settings; its `Default` is git's, and
`IndexConfig::from_config` takes them from the configuration. Nothing is read
from the environment: `GIT_INDEX_VERSION` and `GIT_ALLOW_NULL_SHA1` are
fields too.

## API

| Git | Rust |
|---|---|
| `struct index_state`, `INDEX_STATE_INIT` | `IndexState`, `IndexState::new` |
| `release_index`, `discard_index`, `discard_cache_entry` | dropping it |
| `struct cache_entry`, `make_transient_cache_entry` | `CacheEntry`, `CacheEntry::new` |
| `dup_cache_entry` | `Clone` |
| `ce_stage`, `create_ce_flags`, `create_ce_mode` | `CacheEntry::stage` and functions of the same names |
| `read_index_from` | `IndexState::read`; `IndexState::parse` for bytes in memory |
| `verify_index_checksum`, `verify_ce_order` | `ReadOptions` |
| `is_index_unborn`, `unmerged_index` | `is_unborn`, `is_unmerged` |
| `index_name_pos_sparse`, `index_entry_exists` | `name_pos`, which returns `Result<usize, usize>` like `binary_search` |
| `index_name_pos` | `name_pos`, and `sparse_dir_of` for a path inside a sparse directory |
| `index_name_is_other` | `name_is_other` |
| `add_index_entry`, `ADD_CACHE_*` | `add_entry`, `AddOptions`, `AddEntryError` |
| `remove_index_entry_at`, `remove_file_from_index`, `remove_marked_cache_entries` | `remove_at`, `remove_path`, `remove_marked` |
| `rename_index_entry_at`, `chmod_index_entry` | `rename_entry_at`, `chmod_entry` |
| assigning to `ce->ce_flags` | `update_flags`, which records changes to stored flags |
| `add_file_to_index`, `add_to_index` | `add_file`, `add_with_stat`, which return an `AddedFile`; its `AddOutcome` replaces the verbose output, and it has the warnings about line endings and filters |
| `run_diff_files` with `add_files_to_cache` | `stage::changed_files`; see `plan/stage.md` |
| `die_in_unpopulated_submodule`, `die_path_inside_submodule` (`submodule.c`) | `submodule_of` |
| `ie_match_stat`, `ie_modified`, `CE_MATCH_*` | `match_stat`, `modified`, `MatchOptions` |
| `is_racy_timestamp`, `has_racy_timestamp`, `match_stat_data_racy` | same names |
| `refresh_index`, `REFRESH_*` | `refresh`, `RefreshOptions`; the lines git prints are `RefreshIssue::message` |
| `repo_refresh_and_write_index` | `refresh_and_write` |
| `write_locked_index` with `COMMIT_LOCK` | `write_locked`, which takes the lock by value |
| `write_locked_index` without it, `set_alternate_index_output` | `write_to_lock`, then `LockFile::commit` or `commit_to` |
| `SKIP_IF_UNCHANGED` | `WriteOptions::skip_if_unchanged` |
| `repo_update_index_if_able`, `repo_lock_and_update_index_if_able` | `update_if_able`, `lock_and_update_if_able` |
| `verify_index_from` | `is_current` |
| `index_state_unmerged_to_stage0` | `unmerged_to_stage0` |
| `read_blob_data_from_index` | `read_blob` |
| `move_index_extensions` | `take_extensions` |
| `fill_stat_data`, `match_stat_data` | `StatData::fill`, `StatData::changes` |
| `verify_path`, `verify_path_internal` | `verify_path::verify_path` |

## Index extensions

| Extension | Read | Written |
|---|---|---|
| `TREE` | yes, see `plan/cache-tree.md` | yes |
| `sdir` | yes | yes |
| `EOIE`, `IEOT` | skipped: entries are read on one thread | when git would write them |
| `REUC` | kept as bytes | always |
| `UNTR` | kept as bytes | unless an entry was added or removed |
| `FSMN` | kept as bytes | unless any entry changed |
| `link` | refused, as git refuses an extension it does not know | no |
| other, starting with `A` to `Z` | ignored | no |

Dropping `UNTR` or `FSMN` is safe: git builds them again, only slower. For
`UNTR` that needs `core.untrackedCache=true`; with `keep`, an untracked
cache that was turned on by hand is gone.

## Not ported

| Git | Why |
|---|---|
| Split indexes (`link`, `write_shared_index`) | `split-index`. Reading one is an error |
| `ensure_full_index`, `convert_to_sparse` | `sparse-index`. Adding or removing a path inside a sparse directory is an error |
| `record_resolve_undo` | `resolve-undo`. Resolving a conflict does not record it, so `git checkout -m` cannot restore it |
| `core.ignoreCase` | `name-hash`. Adding files with it set is an error, not a silent duplicate |
| `refresh_fsmonitor`, `CE_FSMONITOR_VALID` | `fsmonitor`. Every entry is checked with `lstat` |
| `preload_index`, threaded reading | only make large indexes faster |
| `repo_index_has_changes`, `overlay_tree_on_index` | `diff`, `revision` |
| `prefetch_cache_entries` | the object store can fetch when asked |
| The `post-index-change` hook | nothing. `write_locked` returns whether the index was written, and `ink` then runs the hook (`plan/hook.md`) |

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| Corrupt file | `die()`, or reads past the end of an entry or extension | an `io::Error`; every length is checked |
| Work tree | the current directory | `IndexRepository::worktree` |
| Pathspec in `refresh_index` | `struct pathspec` | a closure, which can call `Pathspec::matches_entry` |
| Entry with a null object ID | `error()` after part of the lock file is written | the same message, before anything is written |
| `core.fsync` | a set of components | `IndexConfig::fsync`, off by default as in git |
| File/directory conflicts in `add_index_entry` | stops at the first leading directory with other entries | checks every leading directory; the result differs only if the index already had a conflict |
| `is_valid_win32_path` on Windows | checked | not ported |

## Tests

`rust/inkwell/tests/read_cache.rs` does not build git's C code: `read-cache.c`
needs most of libgit. It runs the installed `git` on a scratch repository
instead, and both sides must agree:

- An index written by git, read and written again, has the same bytes: SHA-1
  and SHA-256, versions 2 to 4, with and without a checksum, `EOIE` and
  `IEOT`, with long names and every stored flag.
- Adding files, links, a submodule and an intent-to-add entry gives the bytes
  that `git add` writes.
- `refresh` reports the lines of `git update-index --refresh` and leaves the
  same stat data.
- `verify_path` accepts what `git update-index --cacheinfo` accepts, for
  each setting of `core.protectHFS` and `core.protectNTFS`.
- Racily clean files, updates by another process, merges, split indexes and
  randomly damaged files.

```sh
cargo test -p inkwell-vcs --test read_cache
cargo test -p inkwell-vcs --test read_cache --no-default-features --features async
```

They need `git` on the `PATH` (they were written against 2.53) and only run
on Unix. The Windows code passes `mise run check`, which compiles it.
