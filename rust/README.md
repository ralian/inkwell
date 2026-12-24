# inkwell Rust workspace

This workspace holds the Rust side of inkwell: the `inkwell` library, which
ports components of git and libgit2, the `ink` command-line tool, and the Python
extension module.

| Crate | Path | What it is |
|---|---|---|
| `inkwell_native` | `rust/` (`src/`) | PyO3 extension, built by maturin as `inkwell._native` |
| `inkwell-vcs` | `rust/inkwell` | The ported components and their types; imported as `inkwell` |
| `inkwell-cli` | `rust/inkwell-cli` | The `ink` command-line tool |
| `layout_check` | `rust/layout-check` | Test helper: checks Rust layouts against a C compiler |

## Ported components

`repository::Repository` joins the main ones: the index (`read_cache`,
`cache_tree`), the object store (`odb`), the refs (`refs`) and lock files
(`lockfile`). It is generic over both stores. `object_name::Names` finds objects
in it by name.
`plan/plan.md` lists every converted component with its page, and
`plan/call_flow.md` shows which git commands they cover.

## Collections

C containers map to standard-library types. `inkwell::collections` keeps the
git and libgit2 names as aliases:

| C type | Rust |
|---|---|
| git `hashmap`, `khash`, `strmap`, `oidmap`; libgit2 `hashmap` | `HashMap` / `HashSet` |
| git `strset`, `oidset` | `HashSet` |
| git `strbuf`; libgit2 `git_str` | `Vec<u8>` |
| git `strvec`; libgit2 `git_vector`, `git_array_t`, `git_strarray` | `Vec` |
| git `string_list` | `Vec<StringListItem<T>>` |
| git `oid_array`; libgit2 `git_oidarray` | `Vec` of object IDs |
| git `prio_queue`; libgit2 `git_pqueue` | `BinaryHeap` |
| git `cbtree` | `BTreeMap` |
| git `oidtree` | `BTreeSet<ObjectId>` |

`HashMap` and `HashSet` use the standard hasher. Git's FNV-1a helpers and
khash/libgit2's X31 string hash only fed the C tables.

Git `struct object_id` is `ObjectId`. libgit2 `git_oid` is `GitOid`. The two
C layouts differ, so both types stay.

## Remaining `#[repr(C)]` types

Types that still have to match a C layout stay `#[repr(C)]`, with the same
fields, order, and names as the C structs. Layouts are checked against the
C headers by `tests/git_layout.rs` and `tests/libgit2_layout.rs`.

- Field types are raw pointers, `std::ffi` integers, and
  `Option<unsafe extern "C" fn(..)>` for function pointers. A C field
  named `type` is `type_` in Rust.
- Flexible array members are zero-length arrays of a type with the same
  alignment.
- Constants that go with the structs (`GIT_MAX_RAWSZ`, `GIT_OID_MAX_SIZE`,
  and so on) are ported alongside them.

**git:** `struct object_id` (`hash`), `mem_pool` and `mp_block`, and
`tr2_tbuf`. The EWAH bitmaps (`ewah_bitmap`, its iterators, and `bitmap`)
are ported as owned Rust types in `inkwell::ewah` (see `plan/ewah.md`).

**libgit2:** `git_oid`, `git_str_text_stats` and `git_str_bom_t`,
`git_pool` and `struct git_pool_page`, and `git_bitvec`.

### Types not ported yet

| Project | Component | Why it waits |
|---|---|---|
| git | `commit-slab.h` | Becomes a `Vec` indexed by commit index |
| libgit2 | `commit_list` | Bitfields, needs `git_oid` |
| libgit2 | `sortedcache` | Needs refcount, rwlock and filestamp types first |
| libgit2 | `cache` | Object cache; the table inside it is a `HashMap` |
| libgit2 | `tree-cache` | Not yet looked at in detail |

### Current limits

- **Bitfield layout is checked, not guaranteed.** C leaves the bit order of
  bitfields to the compiler. Remaining bitfields, if added later, assume
  GCC/Clang on a little-endian machine.
- **One platform at a time.** Layouts are compared on the machine running
  the tests. Sizes that differ by platform (`uintmax_t`, `size_t`, enum
  sizes) are only verified for that platform.
- **`git_pool` is the normal build.** With `GIT_DEBUG_POOL` defined,
  libgit2 uses a different `git_pool` (a vector of individual
  allocations), which is not mirrored.
- **libgit2's generated config header is stubbed.** The test uses an
  empty `git2_features.h` instead of the one CMake generates.
- **`git_pool_page` is checked from `pool.c`.** It is private to that
  file, so the test copies its definition out of `pool.c` at test time.
- **`git_str_bom_t` is a Rust enum.** If C code ever stored a value
  outside the six defined ones, reading it in Rust would be undefined
  behavior.
- **Remaining C types are plain data.** They hold raw pointers and do not
  implement `Drop`, `Send` or `Sync`; ownership still follows the C rules.

## Tests

```sh
cd rust && cargo test --workspace
```

The layout tests (`inkwell/tests/git_layout.rs`,
`inkwell/tests/libgit2_layout.rs`) write a small C program that includes the
real headers, compile it with `$CC` (or `cc`), run it, and compare every
remaining `#[repr(C)]` type's size, alignment and field offsets, and the
related constants, with the Rust definitions. Every mismatch is reported.
They need the `git/` and `libgit2/` source trees in the repository root and
fail if they are missing.
