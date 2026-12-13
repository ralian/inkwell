# Pyre Rust workspace

This workspace holds the Rust side of Pyre: the Rust ports of git and
libgit2, and the Python extension module.

| Crate | Path | What it is |
|---|---|---|
| `pyre_native` | `rust/` (`src/`) | PyO3 extension, built by maturin as `pyre._native` |
| `pyre_git` | `rust/git` | Rust ports of git's C components |
| `pyre_libgit2` | `rust/libgit2` | Rust ports of libgit2's C components |
| `layout_check` | `rust/layout-check` | Test helper: checks Rust layouts against a C compiler |

## Phase 1: data structures

The first step of the conversion (see `plan.md` in the repository root) is
to port the C structs of the components that are primarily data
structures. Only the structs are ported so far; the functions that operate
on them are still C.

### How the structs are ported

- Each Rust module mirrors one C translation unit (for example
  `pyre_git::strbuf` mirrors `git/strbuf.h` and `git/strbuf.c`).
- Every type is `#[repr(C)]`, with the same fields as the C struct, in the
  same order, with the same names and equivalent types: raw pointers,
  `std::ffi` integer types, and `Option<unsafe extern "C" fn(..)>` for
  function pointers. A C field named `type` is `type_` in Rust.
- Because the layouts are identical, Rust code and the C code that has not
  been converted yet can pass these values to each other directly.
- C bitfields are stored in a plain integer field named `bitfield`, with a
  getter and setter for each flag (for example
  `StringList::strdup_strings()` and `set_strdup_strings()`).
- Flexible array members (`uintmax_t space[]`) are zero-length arrays
  (`[u64; 0]`) of a type with the same alignment.
- Constants that go with the structs (`GIT_MAX_RAWSZ`, `GIT_OID_MAX_SIZE`,
  vector flags and so on) are ported alongside them.

### Ported

**git** (`pyre_git`): `struct object_id` (`hash`), `strbuf`, `strvec`,
`string_list` and `string_list_item`, `mem_pool` and `mp_block`, `hashmap`,
`hashmap_entry` and `hashmap_iter`, `strmap`, `strmap_entry`, `strintmap`
and `strset`, `prio_queue` and `prio_queue_entry`, `oid_array`, `cb_tree`
and `cb_node`, `oidtree`, `oidmap`, `oidmap_entry` and `oidmap_iter`, the
EWAH bitmaps (`ewah_bitmap`, `ewah_iterator`, `ewah_or_iterator`,
`bitmap`), and `tr2_tbuf`.

**libgit2** (`pyre_libgit2`): `git_oid`, `git_str` (with
`git_str_text_stats` and `git_str_bom_t`), `git_vector`, `git_pqueue`,
`git_pool` and `struct git_pool_page`, `git_bitvec`, `git_array_t(T)` (as
the generic `GitArray<T>`), `git_strarray` and `git_oidarray`.

That is 23 components and 40 types. `plan.md` has the full table, with
each component's level in the conversion order.

### Not ported yet

| Project | Component | Why it waits |
|---|---|---|
| git | `khash.h` | Macros generate a new table type per use; becomes a generic Rust type |
| git | `oidset` | Built on `khash.h` |
| git | `commit-slab.h` | Macros generate a new type per use |
| git | `list.h` | Header-only intrusive list |
| libgit2 | `hashmap.h` (`hashmap_str.h`, `hashmap_oid.h`) | Macros generate a new table type per use; becomes a generic Rust type |
| libgit2 | `index_map` | Built on `hashmap.h` |
| libgit2 | `cache` | Built on `hashmap.h` |
| libgit2 | `commit_list` | Bitfields, needs `git_oid` |
| libgit2 | `sortedcache` | Needs refcount, rwlock and filestamp types first |
| libgit2 | `tree-cache` | Not yet looked at in detail |

### Current limits

- **Only the structs are ported.** None of the C functions are, so these
  types do nothing on their own yet.
- **Bitfield layout is checked, not guaranteed.** C leaves the bit order of
  bitfields to the compiler. The getters and setters assume GCC/Clang on a
  little-endian machine (first bitfield in the lowest bit). The layout test
  confirms this on the machine it runs on; other targets need the test run
  there.
- **One platform at a time.** Layouts are compared on the machine running
  the tests. Sizes that differ by platform (`uintmax_t`, `size_t`, enum
  sizes) are only verified for that platform.
- **`git_pool` is the normal build.** With `GIT_DEBUG_POOL` defined,
  libgit2 uses a different `git_pool` (a vector of individual
  allocations), which is not mirrored.
- **libgit2's generated config header is stubbed.** The test uses an
  empty `git2_features.h` instead of the one CMake generates. None of its
  options change the checked layouts, except `GIT_DEBUG_POOL` above.
- **`git_pool_page` is checked from `pool.c`.** It is private to that
  file, so the test copies its definition out of `pool.c` at test time.
- **`git_array_t(T)` is checked for one element type** (`int`). The C
  macro declares the same `{ T *ptr; size_t size, asize; }` shape for every
  type, so `GitArray<T>` follows it for any `T`.
- **Not all values are valid when zeroed.** An empty `strbuf`, `strvec` or
  `git_str` points at a shared static buffer in C (`strbuf_slopbuf`,
  `empty_strvec`, `git_str__initstr`), so an all-zero value is not a
  valid empty one. No `Default` implementations are provided for this
  reason.
- **`git_str_bom_t` is a Rust enum.** If C code ever stored a value
  outside the six defined ones, reading it in Rust would be undefined
  behavior.
- **Types are plain data.** They hold raw pointers and do not implement
  `Drop`, `Send` or `Sync`; ownership still follows the C rules.

## Tests

```sh
cd rust && cargo test --workspace
```

The layout tests (`git/tests/layout.rs`, `libgit2/tests/layout.rs`) write a
small C program that includes the real headers, compile it with `$CC` (or
`cc`), run it, and compare every type's size, alignment and field offsets,
the bytes produced by setting each bitfield, and the related constants with
the Rust definitions. Every mismatch is reported. They need the `git/` and
`libgit2/` source trees in the repository root and fail if they are
missing.
