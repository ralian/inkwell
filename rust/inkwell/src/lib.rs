//! Types needed for the git and libgit2 conversions.
//!
//! Collection types are aliases of standard-library containers
//! (`HashMap`, `HashSet`, `Vec`, `BTreeMap`, `BTreeSet`, `BinaryHeap`).
//! Remaining types that still have to match C layouts are `#[repr(C)]`
//! and are checked against the C headers by `tests/git_layout.rs` and
//! `tests/libgit2_layout.rs`. A C field named `type` is `type_`.
//!
//! File I/O in [`tempfile`], [`lockfile`], [`csum_file`], [`config`], [`odb`], [`read_cache`],
//! [`cache_tree`], [`refs`], [`repository`], [`setup`], [`commit`], [`commit_reach`], [`hook`],
//! [`ident`], [`pathspec`], [`dir`], [`stage`], [`checkout`], [`branch`], [`attr`], [`convert`] and [`object_name`] is blocking with the `sync` feature (the
//! default) and async on tokio with `async` (and `default-features = false`). If both are on,
//! `sync` wins.

#[cfg(not(any(feature = "sync", feature = "async")))]
compile_error!("enable the `sync` or the `async` feature of inkwell-vcs");

pub mod attr;
pub mod bitvec;
pub mod branch;
pub mod cache_tree;
pub mod checkout;
pub mod collections;
pub mod commit;
pub mod commit_reach;
pub mod config;
pub mod convert;
pub mod csum_file;
pub mod ctype;
pub mod date;
pub mod diff;
pub mod dir;
pub mod ewah;
mod filter;
pub mod git_str;
pub mod hash;
pub mod hex_ll;
pub mod hook;
pub mod ident;
pub mod linear_assignment;
pub mod lockfile;
pub mod map;
pub mod mem_pool;
pub mod object;
pub mod object_name;
pub mod odb;
pub mod oid;
pub mod parse;
pub mod pathspec;
mod pkt_line;
pub mod pool;
pub mod read_cache;
pub mod refs;
pub mod repository;
pub mod setup;
pub mod stage;
pub mod statinfo;
pub mod string_list;
pub mod tempfile;
pub mod tr2_tbuf;
pub mod tracking;
pub mod varint;
pub mod verify_path;
pub mod wildmatch;
pub mod xdiff;
pub mod zlib;
