# libgit2 `unix/map`, `win32/map` and the `memmap2` crate

libgit2's `src/util/map.h` declares one memory-map API, `p_mmap` and
`p_munmap` over a `git_map`, with one implementation per platform:
`src/util/unix/map.c` (`mmap`) and `src/util/win32/map.c`
(`CreateFileMapping` and `MapViewOfFile`). `src/util/posix.c` also has a
`NO_MMAP` version that reads the range into memory. The standard library
has no memory maps, so `inkwell::map` ports both platform files at once on
the `memmap2` crate, which wraps the same system calls. Page sizes come from
`libc::sysconf` on Unix and `windows-sys` `GetSystemInfo` on Windows. The
`NO_MMAP` version is not ported: reading a file into a `Vec<u8>` does the
same job.

Git has its own maps (`xmmap` in `wrapper.c` over `compat/mmap.c` and
`compat/win32mmap.c`). `compat/` is outside this plan, but git's callers can
use `inkwell::map` too. The first one is `odb/pack.rs`, which maps packs and
their indexes whole instead of in windows. The index and loose objects are
read into a `Vec<u8>`.

## API

| libgit2 | Rust |
|---|---|
| `git_map` | `Map`, which dereferences to `&[u8]` |
| `p_mmap(out, len, prot, flags, fd, offset)` | `unsafe Map::new(&file, offset, len, access, sharing)` |
| `p_munmap` | dropping the `Map` |
| `GIT_PROT_READ` / `GIT_PROT_WRITE` | `Access::Read` / `Access::ReadWrite` |
| `GIT_MAP_SHARED` (and `GIT_MAP_FILE`) / `GIT_MAP_PRIVATE` | `Sharing::Shared` / `Sharing::Private` |
| writing through `map.data` | `Map::as_mut_slice`, `None` for a read-only map |
| `git__page_size` | `page_size()` |
| `git__mmap_alignment` | `mmap_alignment()`: the page size on Unix, the allocation granularity (usually 64 KiB) on Windows |

`Map::new` takes a `&File`. A caller still holding a C file descriptor can
wrap it in `ManuallyDrop<File>` with `File::from_raw_fd` (Unix) or
`from_raw_handle` on the result of `_get_osfhandle` (Windows).

## Where Rust differs from libgit2

| Case | libgit2 | Rust |
|---|---|---|
| `len` is 0 | assertion fails | `InvalidInput` error |
| offset not a multiple of the alignment | works on Unix, error on Windows | works on both: `memmap2` maps from the boundary below and hides the extra bytes |
| `GIT_PROT_WRITE` with `GIT_MAP_PRIVATE` on Windows | ignores the flag and writes to the file | copy-on-write, as on Unix |
| `GIT_PROT_EXEC`, `GIT_MAP_FIXED` | `EXEC` ignored, `FIXED` asserts | not offered |
| unmap fails on Windows | error returned | ignored, as in any `Drop` |

Callers that align offsets by hand (`indexer.c`) keep working;
the alignment is then simply a no-op.

## Outside changes to a mapped file

A map is a view of the file, not a copy. This is why `Map::new` is
`unsafe`, and every call needs a `// SAFETY` comment saying why the file
will not change while the map lives.

- **Writes to the file** (by this process, C code, or another program)
  change the bytes behind the `&[u8]`. Rust assumes a shared reference
  never changes, so this is undefined behavior, not merely stale data.
  `Sharing::Private` does not help: until a page is first written to, it
  can still show the file's changes (Linux does).
- **Truncating the file** makes reading a page past the new end fault:
  `SIGBUS` on Unix, `EXCEPTION_IN_PAGE_ERROR` on Windows. The process dies.
  I/O errors on network or removable drives do the same. libgit2 has the
  same exposure; Rust only makes it explicit.
- **On Windows** a live map stops the file from being truncated and
  usually from being deleted or renamed over, so a long-lived map can make
  `git gc` or a repack fail. Unix lets the file be deleted and the map keeps
  the old contents.

Which callers are safe:

| Caller | What it maps | Safe? |
|---|---|---|
| `pack.c`, `mwindow.c`, git's `packfile.c` (`odb/pack.rs`), `midx.c`, `commit_graph.c` | packs, pack indexes, multi-pack index, commit-graph | yes: written to a temporary file and renamed into place, never rewritten |
| `refdb_fs.c` | `packed-refs` | yes: replaced through a lock file and rename |
| `indexer.c` | the pack it is writing | yes: only the indexer has it open |
| `diff_file.c` | working-tree files | **no**: users and editors change them at any time. Read them into a `Vec<u8>` when this is ported |

## Tests

Unit tests in `rust/inkwell/src/map.rs` check reads at aligned and
unaligned offsets, that shared writes reach the file and private ones do
not, that a read-only map is not writable, and the errors for empty maps and
files opened read-only. They do not compare against the C code, which only
forwards to the same system calls. They run on Unix only; the Windows code
passes `mise run check`, which compiles it.
