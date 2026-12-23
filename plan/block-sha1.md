# Git `block-sha1` and the `sha1` crate

Git's `block-sha1/sha1.c` and `block-sha1/sha1.h` are a plain SHA-1
implementation: `blk_SHA1_Init`, `blk_SHA1_Update`, and `blk_SHA1_Final`.
The `sha1` crate provides the same digest, so `rust/inkwell` does not port
that C code and does not wrap the crate. Callers use `sha1::{Sha1, Digest}`
directly.

SHA1DC is collision-detecting SHA-1 and is a different algorithm. It stays
in the conversion lists.

`rust/inkwell/tests/block_sha1.rs` checks the crate against git's
`block-sha1` for the vectors in `git/t/unit-tests/u-hash.c`, for updates
split across the 64-byte block boundary, and for a cloned hasher.

## Crate equivalents

| Git | Rust |
|---|---|
| `blk_SHA1_Init` | `Sha1::new` |
| `blk_SHA1_Update` | `Digest::update` |
| `blk_SHA1_Final` | `Digest::finalize` |
| one-shot hash | `Sha1::digest` |
| copy of `blk_SHA_CTX` | `Sha1::clone` |
