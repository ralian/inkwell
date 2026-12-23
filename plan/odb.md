# Git object store: `odb`, `object-file`, `packfile`

`rust/inkwell` ports reading and writing objects in `inkwell::odb`.
`FileStore` implements the `ObjectStore` trait for an `objects` directory and
its alternates. Python has it as `inkwell.odb.FileObjectStore`. Like
`lockfile`, it is written once with `maybe-async`; mapped packs are read by
page faults, which block in both modes.

```rust
let store = FileStore::open(Path::new(".git/objects"), HashAlgo::Sha1).await?;
let oid = store.write_object(ObjectType::Blob, b"hello\n").await?;
```

## API

| Git | Rust |
|---|---|
| `odb_new`, `odb_source_files_new` | `FileStore::open` |
| `odb_has_object`, rechecking packs | `has_object` |
| `odb_read_object` | `read_object` |
| `odb_read_object_info`, for the type | `object_type`; packed objects are not inflated for it |
| `odb_for_each_object` with a prefix, `disambiguate_state` | `find_prefix` |
| `odb_count_objects` | `approximate_count`, used to choose how long short IDs are |
| `odb_write_object`, `odb_freshen_object` | `write_object` |
| `odb_reprepare` | done when an object is not found |
| `read_object_info_from_path`, `write_loose_object` | `odb/loose.rs` |
| `load_idx`, `bsearch_pack`, `unpack_entry` | `odb/pack.rs` |
| `prepare_alternates`, `prepare_packed_git_one` | `odb/files.rs` |
| `finalize_object_file` | `TempFile::persist_new` |

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| Not found, and a pack or alternate is unusable | message on stderr, then "missing" | an error that names it |
| Damaged delta base | reads the base from elsewhere | looks for another copy of the whole object |
| ID deltas that form a loop | loops until memory runs out | an error |
| Pack deleted while open | stays in the list | dropped at the next scan |
| Freshening a pack | once per process | on every write of an object in it, since a store may live long |
| Object files | mapped | read into memory |

The first row matters most to callers: `has_object` and `read_object` can
fail for an object that git would report as missing. In Python this is an
`OSError`. `write_object` is not affected: it writes the object instead.

## Stores written in Python

`inkwell.odb.ObjectStore` and `inkwell.refs.RefStore` are base classes that
Python code can implement, but no Rust function accepts such a store yet. We may
want to support it. To keep it possible:

- **Store traits stay small.** They take and return plain values: no borrowed
  results, callbacks or open transactions.
- **Rust code stays generic over the trait**, as `cache_tree` is. The traits
  cannot be used as `dyn` in the `async` build, but a type in `rust/src` that
  holds the Python object can implement them.
- **`Repository` is generic over its stores.** `Repository::with_stores` takes
  any `ObjectStore` and `RefStore`; its tests use stores in memory.

What to know when building it:

- Each call has to attach to the Python interpreter, so Rust threads that
  share a Python store take turns under the GIL.
- Python exceptions survive the way through Rust: PyO3 wraps a `PyErr` in an
  `io::Error` and unwraps it again.
- The extension is the `sync` build, so `async def` methods are not supported.
- The wrapper should check that `write_object` returns the ID that
  `hash_object` gives, since a wrong ID would end up in trees.

A store has to implement `find_prefix`. `object_type` and, in Rust,
`approximate_count` have defaults that use the other methods.

## Not ported

- `core.sharedRepository`, `core.compression` and `core.fsync`: loose objects
  get the umask's permissions, level 1 and no `fsync`, git's defaults. In a
  shared repository, new objects and their directories do not get the
  group's permissions, so other members may be unable to add objects there.
- `GIT_ALTERNATE_OBJECT_DIRECTORIES`.
- `refs/replace/`: replaced objects are returned as they are stored, and
  `is_replaced` is always false.
- Promisor remotes: objects that a partial clone left out are missing, and
  `has_promisor_remote` is always false.
- Compatibility object maps.
- The multi-pack index and the delta base cache. Each pack's `.idx` is used,
  and each read applies its whole delta chain.
- Streaming, listing objects and writing packs.
- SHA-1 collision detection; see `plan/csum-file.md`.

## Tests

`rust/inkwell/tests/odb.rs` compares with the installed `git` for SHA-1 and
SHA-256: loose objects, packs with both kinds of delta and both index
versions, repacking under an open store, alternates, freshening, and damaged
or hostile files. `tests/test_odb.py` covers the Python class.

### Do not run the `sync` and `async` suites at the same time

Tests that compare with C compile probe programs to fixed paths, in Cargo's
`target/tmp` or the system's temporary directory. Both builds use the same
paths, so one run can overwrite a probe that the other is executing. It then
fails with `ExecutableFileBusy` ("Text file busy"), and `cargo test` skips the
remaining test binaries. This affects all probe tests, not the `odb` tests.

Run one after the other:

```sh
cargo test --workspace
cargo test -p inkwell-vcs --no-default-features --features async
```

To run them together, give one its own `--target-dir` and its own `TMPDIR`.
