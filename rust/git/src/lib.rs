//! Rust ports of git's C components.
//!
//! Collection types are aliases of standard-library containers
//! (`HashMap`, `HashSet`, `Vec`, `BTreeMap`, `BTreeSet`, `BinaryHeap`).
//! Remaining types that still have to match C layouts are `#[repr(C)]`
//! and are checked against the C headers by `tests/layout.rs`.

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
