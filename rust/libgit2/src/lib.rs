//! Rust ports of libgit2's C components.
//!
//! Collection types are aliases of standard-library containers
//! (`Vec`, `BinaryHeap`). Remaining types that still have to match C
//! layouts are `#[repr(C)]` and are checked against the C sources by
//! `tests/layout.rs`. A C field named `type` is `type_`.

pub mod array;
pub mod bitvec;
pub mod git_str;
pub mod oid;
pub mod oidarray;
pub mod pool;
pub mod pqueue;
pub mod strarray;
pub mod vector;
