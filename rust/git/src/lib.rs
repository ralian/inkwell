//! Rust ports of git's C components.
//!
//! Each module mirrors one translation unit of git (`git/<name>.c` and
//! `git/<name>.h`). Types are `#[repr(C)]` with the same fields, in the same
//! order and with the same names as the C structs, so values can be passed
//! between Rust and the C code that has not been converted yet. The layouts
//! are checked against the C headers by `tests/layout.rs`.
//!
//! So far only data structures are ported; their functions are still in C.

pub mod cbtree;
pub mod ewah;
pub mod hash;
pub mod hashmap;
pub mod mem_pool;
pub mod oid_array;
pub mod oidmap;
pub mod oidtree;
pub mod prio_queue;
pub mod strbuf;
pub mod string_list;
pub mod strmap;
pub mod strvec;
pub mod tr2_tbuf;
