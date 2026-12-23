# Git `cache-tree`

The cache tree records, for each directory of the index, the tree object
that its entries make up. It is stored in the index's `TREE` extension.
Changing an entry invalidates the directories above it, so `git commit` and
`git write-tree` only write the trees that changed. `rust/inkwell` ports
`cache-tree.c` in `inkwell::cache_tree`.

```rust
let tree = index.write_tree(&store, &WriteTreeOptions::default(), None).await?;
```

It reads and writes objects through the `odb::ObjectStore` trait, which
`odb::FileStore` implements; see `plan/odb.md`. Like `lockfile`, it
is written once with `maybe-async`.

## API

| Git | Rust |
|---|---|
| `struct cache_tree`, `cache_tree()` | `CacheTree`, `CacheTree::new` |
| `cache_tree_free` | dropping it |
| `entry_count`, negative if invalid | `CacheTree::entry_count() -> Option<u32>` |
| `struct cache_tree_sub`, `cache_tree_sub`, `cache_tree_subtree_pos` | private; `CacheTree::subtrees` and `CacheTree::find` to look |
| `cache_tree_read`, `cache_tree_write` | `CacheTree::parse`, `CacheTree::to_bytes` |
| `cache_tree_invalidate_path` | `IndexState::invalidate_path`, `CacheTree::invalidate` |
| `cache_tree_fully_valid` | `IndexState::cache_tree_fully_valid` |
| `cache_tree_update` | `IndexState::update_cache_tree` |
| `cache_tree_verify` | `IndexState::verify_cache_tree` |
| `prime_cache_tree` | `IndexState::prime_cache_tree` |
| `write_in_core_index_as_tree` | `IndexState::write_tree`, which returns the ID and not a `struct tree` |
| `write_index_as_tree` | `cache_tree::write_index_as_tree` |
| `cache_tree_matches_traversal` | `CacheTree::matches_traversal`, with the directory's path instead of a `struct traverse_info` |
| `WRITE_TREE_MISSING_OK`, `WRITE_TREE_IGNORE_CACHE_TREE` | `WriteTreeOptions` |
| `WRITE_TREE_DRY_RUN`, `WRITE_TREE_REPAIR` | `WriteTreeMode`, as they exclude each other |
| `WRITE_TREE_SILENT` | the caller decides whether to print the error |
| `WRITE_TREE_UNREADABLE_INDEX`, `_UNMERGED_INDEX`, `_PREFIX_ERROR` | `WriteTreeError`, whose `Display` is git's message |

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| `die()` and `BUG()` | exits | an error. `BUG("unmerged index entries")` is `WriteTreeError::Unmerged` |
| Duplicate or miscounted subdirectories in `TREE` | `die()` | the extension is ignored, like other malformed contents |
| `TREE` nested deeper than 1024 directories | recursion without a limit | ignored; writing the tree builds it again |
| A failed update | keeps the subdirectories it had finished | drops those of the directories that failed, so the next update repeats that work |
| `odb_transaction_begin`, `prefetch_cache_entries` | around the update | left to the object store |
| Checking a node inside a sparse directory | expands the index first | an error; `sparse-index` is not ported |

Tree IDs use plain SHA-1 without collision detection, both those only
computed here (`DryRun`, `Repair`, `verify_cache_tree`) and those stored
through `odb::FileStore`; see `plan/csum-file.md`.

## Tests

`rust/inkwell/tests/cache_tree.rs` uses the installed `git` as the object
store and as the reference, for SHA-1 and SHA-256:

- `write_tree` gives the IDs and the cache tree of `git write-tree`, also
  after changes that invalidate part of it and with intent-to-add entries.
- Priming from a tree gives the cache tree that writing the tree gives.
- Sparse directories are single nodes, and a sparse index is written back
  byte for byte.
- `DryRun`, `Repair`, the lock handling of `write_index_as_tree`, truncated
  extensions, and git's messages for unmerged, conflicting and missing
  entries.

One conflict (`d`, `d-e`, `d/f`) is checked only against the message in
`git/cache-tree.c`, because the installed git 2.53 does not detect it.

```sh
cargo test -p inkwell-vcs --test cache_tree
cargo test -p inkwell-vcs --test cache_tree --no-default-features --features async
```
