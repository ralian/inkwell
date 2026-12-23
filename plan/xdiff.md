# Git `xdiff`

Git's `xdiff/` is LibXDiff by Davide Libenzi, changed by git. It finds the
lines two files have in common, turns the rest into an edit script, writes
unified diff hunks, and merges three files. `inkwell::xdiff` ports it file
by file, one submodule per C file:

| C file | Rust module | Contents |
|---|---|---|
| `xdiff.h` | `xdiff` | flags |
| `xutils.c`, `xutils.h` | `xdiff::utils` | line hashing and comparison, hunk headers |

Each port is checked against git's own `xdiff/`, compiled with `ctype.c`
into a C program by `rust/inkwell/tests/common/xdiff.rs`. A test sends one
case per line, with byte strings in hex so that they can hold newlines,
and compares git's answer with the Rust one.

## Replaced by the standard library

| Git | Rust |
|---|---|
| `mmfile_t`, `xdl_mmfile_first`, `xdl_mmfile_size` | `&[u8]` |
| `chastore_t`, `xdl_cha_init`, `xdl_cha_alloc`, `xdl_cha_free` | `Vec` |
| `XDL_ALLOC_ARRAY`, `XDL_CALLOC_ARRAY`, `XDL_ALLOC_GROW`, `xdl_alloc_grow_helper` | `Vec` |
| `xdl_malloc`, `xdl_free`, ... | Rust allocation |
| `XDL_MIN`, `XDL_MAX`, `XDL_ABS` | `min`, `max`, `abs` |
| `XDL_ISSPACE` | `inkwell::ctype::is_space` (git's `isspace`: no `\v` or `\f`) |

Git's xdiff returns -1 when an allocation fails. Rust aborts on allocation
failure instead, so the ports do not return errors for it.

## Flags (`xdiff.h`)

The `xpparam_t.flags` bits keep their values and lose the `XDF_` prefix:
`NEED_MINIMAL`, `IGNORE_WHITESPACE`, `IGNORE_WHITESPACE_CHANGE`,
`IGNORE_WHITESPACE_AT_EOL`, `IGNORE_CR_AT_EOL`, `WHITESPACE_FLAGS`,
`IGNORE_BLANK_LINES`, `PATIENCE_DIFF`, `HISTOGRAM_DIFF`,
`DIFF_ALGORITHM_MASK` and `INDENT_HEURISTIC`. `XDF_DIFF_ALG` is
`xdiff::diff_alg`. Flags are `u64` (`unsigned long`).

## `xutils`

`rust/inkwell/tests/xdiff_utils.rs` compares 96 156 cases: line hashes
and `recmatch` / `blankline` for random lines under all 16 combinations of
the whitespace flags, `hashbits` and `bogosqrt` around powers of two,
`guess_lines`, `num_out`, and the hunk header and diff line callbacks.

| Git | Rust |
|---|---|
| `xdemitcb_t` | `utils::Emit` trait |
| `out_line(priv, mb, nbuf)` | `Emit::line(&mut self, parts)` |
| `out_hunk(priv, ...)`; `NULL` to get formatted header lines | `Emit::hunk`, whose default formats the header and calls `line` |
| callback returns -1 | callback returns `Err(Emit::Error)`, which is passed back |
| `xdl_bogosqrt` | `utils::bogosqrt` |
| `xdl_emit_diffrec` | `utils::emit_diffrec` |
| `xdl_guess_lines` | `utils::guess_lines` |
| `xdl_blankline` | `utils::blankline` |
| `xdl_recmatch` | `utils::recmatch` |
| `xdl_hash_record_verbatim` | `utils::hash_record_verbatim` |
| `xdl_hash_record_with_whitespace` | `utils::hash_record_with_whitespace` |
| `xdl_hash_record` | `utils::hash_record` |
| `xdl_hashbits` | `utils::hashbits` |
| `xdl_num_out` | `utils::push_num` |
| `xdl_emit_hunk_hdr`, `xdl_format_hunk_hdr` | `utils::emit_hunk_hdr`, `Emit::hunk` |
| `"\n\\ No newline at end of file\n"` | `utils::NO_NEWLINE` |

The hash functions take the rest of the file and return the hash and the
length of the line, newline included, instead of advancing a pointer.
`xdl_hash_record_verbatim` hashes two bytes per step; the Rust version is
the one-byte djb2 loop it is equal to.

Kept from git:

- **`push_num` writes a negative number's sign after its digits**
  (`12-`), because `xdl_num_out` writes the sign first into a buffer it
  fills backwards. Hunk headers never hold a negative number.
- The default hunk header is cut to git's 128-byte buffer, so a long
  function name is shortened.

`xdl_fall_back_diff` is in `xutils.c` but calls `xdl_do_diff`, so it comes
with the `xdiffi` port.
