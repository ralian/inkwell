//! Types needed for the git and libgit2 conversions.
//!
//! Collection types are aliases of standard-library containers
//! (`HashMap`, `HashSet`, `Vec`, `BTreeMap`, `BTreeSet`, `BinaryHeap`).
//! Remaining types that still have to match C layouts are `#[repr(C)]`
//! and are checked against the C headers by `tests/git_layout.rs` and
//! `tests/libgit2_layout.rs`. A C field named `type` is `type_`.

pub mod bitvec;
pub mod collections;
pub mod ctype;
pub mod diff;
pub mod ewah;
pub mod git_str;
pub mod hash;
pub mod hex_ll;
pub mod linear_assignment;
pub mod map;
pub mod mem_pool;
pub mod oid;
pub mod parse;
pub mod pool;
pub mod string_list;
pub mod tr2_tbuf;
pub mod varint;
pub mod wildmatch;
pub mod xdiff;
pub mod zlib;
