//! Rust ports of libgit2's C components.
//!
//! Each module mirrors one translation unit of libgit2 (under
//! `libgit2/src/util/` or `libgit2/src/libgit2/`), or a public header in
//! `libgit2/include/git2/`. Types are `#[repr(C)]` with the same fields, in
//! the same order and with the same names as the C structs (a C field named
//! `type` is `type_`), so values can be passed between Rust and the C code
//! that has not been converted yet. The layouts are checked against the C
//! sources by `tests/layout.rs`.
//!
//! So far only data structures are ported; their functions are still in C.

pub mod array;
pub mod bitvec;
pub mod git_str;
pub mod oid;
pub mod oidarray;
pub mod pool;
pub mod pqueue;
pub mod strarray;
pub mod vector;
