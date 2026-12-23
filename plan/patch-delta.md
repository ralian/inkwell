# Git `patch-delta` and the Rust standard library

Git's `patch-delta.c` rebuilds a target buffer from a source buffer and a
delta of copy and insert opcodes. `rust/inkwell` applies the same deltas, in
`inkwell::diff::patch`.

`rust/inkwell/tests/patch_delta.rs` rebuilds deltas from `diff::delta` and
compares the result size and hash with git's `patch_delta`, including
truncated and reserved-opcode inputs.

`inkwell::odb` uses it to read deltified objects from packs, whose contents
are untrusted. Git allocates the size that the delta claims to produce. Here
that size only limits the first allocation together with the lengths of the
source and the delta, so a corrupt pack cannot abort the process.

## API

| Git | Rust |
|---|---|
| `patch_delta` | `diff::patch`, returning `Option<Vec<u8>>` |
| `DELTA_SIZE_MIN` | checked inside `diff::patch` |
| `get_delta_hdr_size` | `inkwell::varint::decode_size` |

## Standard library replacements

| Git | Rust |
|---|---|
| `xmallocz` output buffer | `Vec<u8>`, which grows with the output |
| copy and insert `memcpy` | `extend_from_slice` |
| opcode field parsing macros | bit tests and shifts |
