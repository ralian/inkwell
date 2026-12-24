# Git `csum-file`

Git writes the index, packs, pack indexes, the multi-pack index, the
commit-graph and bitmaps through a `struct hashfile`. It buffers writes,
hashes every byte on the way out, and can end the file with that hash, so
a reader can tell the file is complete and unchanged. `csum-file.c` also
has a check mode, which compares the bytes with an existing file instead
of writing them, and `hashfile_checksum_valid` for the reading side.
`rust/inkwell` ports all of it in `inkwell::csum_file`.

```rust
let mut f = HashFile::new(HashAlgo::Sha1, lock.file().unwrap(), "index");
f.write(b"DIRC").await?;
f.write_be32(2).await?;
// ...
let (hash, file) = f.finalize(Trailer::Write).await?;
file.sync_all().await?; // CSUM_FSYNC
```

Like `tempfile` and `lockfile`, it is written once with `maybe-async`. With
`sync` the sink is any `std::io::Write`; with `async` it is any unpinned
`tokio::io::AsyncWrite`, and each flush waits for the sink to pass the
bytes on, as `write_in_full` does in git. See `plan/lockfile.md`.

## Hash algorithms

`csum-file` picks its hash at run time from the repository, so it needs
part of git's `hash.c`: `struct git_hash_algo` and `struct git_hash_ctx`.
They are in `inkwell::hash`, over the `sha1` and `sha2` crates, and the
index and the object store use them too. Of the rest of `hash.c`, the lookups
by name and by format ID are not ported. `oid_to_hex` from `hex.c` is
`ObjectId`'s `Display`.

| Git | Rust |
|---|---|
| `struct git_hash_algo`, `hash_algos[]` | `hash::HashAlgo` |
| `hash_algo_ptr_by_number`, `hash_algo_by_ptr` | `HashAlgo::from_id`, `HashAlgo::id` |
| `name`, `format_id`, `rawsz`, `hexsz`, `blksz` | the methods of the same names |
| `null_oid` | `HashAlgo::null_oid` |
| `GIT_SHA1_FORMAT_ID`, `GIT_SHA256_FORMAT_ID`, `GIT_MAX_BLKSZ` | same names |
| `struct git_hash_ctx`, `git_hash_init` | `hash::HashCtx::new` |
| `git_hash_update` | `HashCtx::update` |
| `git_hash_clone` | `Clone` |
| `git_hash_final_oid` | `HashCtx::finalize(self) -> ObjectId` |
| `git_hash_final` | `HashCtx::finalize`, then `ObjectId::as_bytes` |
| `git_hash_discard` | dropping the `HashCtx` |
| `unsafe_hash_algo` | none: SHA-1 here is always plain SHA-1 |

`finalize` takes the context by value, so git's `BUG()`s for an inactive
context cannot happen.

Git's SHA-1 is SHA1DC, which detects collision attacks, and
`unsafe_hash_algo` lets checksums use a faster plain SHA-1 instead.
`csum-file` always asks for that one. `HashCtx` is only plain SHA-1, which
gives the same digest as SHA1DC for any input that is not a collision
attack. Object IDs are computed with it as well (`odb::hash_object`), so
unlike git, `inkwell` does not notice a collision attack in an object. That
needs SHA1DC, from `sha1dc/sha1` or the `sha1-checked` crate.

## API

| Git | Rust |
|---|---|
| `struct hashfile` | `csum_file::HashFile<W>`, which owns its sink `W` |
| `hashfd(algo, fd, name)` | `HashFile::new(algo, sink, name)` |
| `hashfd_ext(algo, fd, name, opts)` | `HashFile::with_options(algo, sink, name, &HashFileOptions)` |
| `struct hashfd_options` `buffer_len` | `HashFileOptions::buffer_len`, `0` for `DEFAULT_IO_BUFFER_SIZE` |
| `f->skip_hash = 1` | `HashFileOptions::skip_hash` |
| `hashfd_check(algo, name)` | `HashFile::check(algo, path)`, a `HashFile<NullSink>` |
| `hashwrite` | `HashFile::write` |
| `hashwrite_u8`, `_be32`, `_be64` | `write_u8`, `write_be32`, `write_be64` |
| `hashflush` | `HashFile::flush` |
| `hashfile_total` | `HashFile::total` |
| `crc32_begin`, `crc32_end` | `HashFile::crc32_begin`, `HashFile::crc32_end` |
| `struct hashfile_checkpoint`, `hashfile_checkpoint` | `HashFile::checkpoint() -> Checkpoint` |
| `hashfile_checkpoint_init`, `hashfile_checkpoint_release` | none: `checkpoint` makes one, `Drop` releases it |
| `hashfile_truncate` | `HashFile::truncate(&Checkpoint)`, on `HashFile<tempfile::File>` |
| `finalize_hashfile(f, result, component, flags)` | `HashFile::finalize(self, Trailer) -> (ObjectId, W)` |
| `CSUM_HASH_IN_STREAM` | `Trailer::Write`; `Trailer::Omit` without it |
| `CSUM_FSYNC` | the caller syncs the returned sink (`File::sync_all`) |
| `CSUM_CLOSE` | the caller closes or drops the returned sink |
| `free_hashfile` | dropping the `HashFile` |
| `hashfile_checksum_valid` | `csum_file::checksum_valid(algo, data) -> Option<()>` |
| `DEFAULT_IO_BUFFER_SIZE` | `csum_file::DEFAULT_IO_BUFFER_SIZE` |
| `die()` and `die_errno()` | `Err(io::Error)` with git's message; `die_errno`'s adds `: <error>` |

`finalize` takes the hashfile by value and gives the sink back, so the
file cannot be written through the hashfile after it is finalized.
Syncing and closing then happen after the trailer is written, in the
same order as in git. The hash comes back as an `ObjectId` tagged with the
algorithm; `ObjectId::as_bytes` is the `rawsz` bytes git copies into
`result`.

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| Write, read or check failure | `die()` | an `io::Error` with the same message. The sink and hash are then unspecified: drop the hashfile |
| Out of space | `errno == ENOSPC` | `io::ErrorKind::StorageFull`, which is the same test on Unix and also covers Windows |
| Progress meter (`tp`, `display_throughput`) | updated on each flush | not ported: `progress` is a terminal helper, out of scope |
| `fsync_component_or_die` and `core.fsync` | inside `finalize_hashfile` | the caller syncs the sink. `read_cache` does if `core.fsync` includes the index (`IndexConfig::fsync`) |
| Write length | `uint32_t count` | any `&[u8]` |
| `hashfile_checksum_valid` on input shorter than a hash | computes `total_len - rawsz`, which wraps, then returns 0 | checks the length first |
| `hashfile_truncate` | `ftruncate` and `lseek` on the fd | `set_len` and a seek, only for a `tempfile::File` sink |

## Tests

`rust/inkwell/tests/csum_file.rs` builds a C program from `csum-file.c`,
`hash.c`, `block-sha1/sha1.c` and `sha256/block/sha256.c`, with stubs for
`wrapper.c`, `die` and the progress meter. Both sides run the same scripts
of writes, `hashwrite_u8`/`_be32`/`_be64`, flushes, CRCs, totals,
checkpoints and truncates, and must print the same CRCs, totals and final
hash and leave the same file:

- `writes_match_c`: random scripts for SHA-1 and SHA-256, buffers of 1, 7,
  64, 4096 bytes and the default, with and without the trailer and with
  `skip_hash`. Writes are chosen around the buffer size, so both the
  buffered path and the direct path for a full buffer run.
- `checkpoints_match_c`: truncating back to a checkpoint, twice in a row,
  and writing on.
- `check_mode_matches_c`: check mode accepts the file it should, and
  fails with git's message for a changed byte, a missing last byte and an
  extra byte.
- `checksum_valid_matches_c`: valid and corrupt trailers, a file that is
  only a trailer, and files shorter than a hash.

```sh
cargo test -p inkwell-vcs --test csum_file
cargo test -p inkwell-vcs --test csum_file --no-default-features --features async
```
