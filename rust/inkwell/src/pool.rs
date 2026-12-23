//! Chunked allocator for many small items freed together. Mirrors
//! `src/util/pool.h` and `src/util/pool.c`.
//!
//! This is the normal build. With `GIT_DEBUG_POOL` defined, libgit2 uses a
//! different `git_pool` (a vector of individual allocations), which is not
//! mirrored here.

/// `struct git_pool_page`: one page of a [`GitPool`]. Private to `pool.c`
/// in C. The page's memory follows the header as an 8-byte-aligned
/// flexible array (`data`).
#[repr(C)]
#[derive(Debug)]
pub struct GitPoolPage {
    pub next: *mut GitPoolPage,
    pub size: usize,
    pub avail: usize,
    /// `GIT_ALIGN(char data[GIT_FLEX_ARRAY], 8)`.
    pub data: [u64; 0],
}

/// `git_pool`.
#[repr(C)]
#[derive(Debug)]
pub struct GitPool {
    /// Allocated pages, most recent first.
    pub pages: *mut GitPoolPage,
    /// Size of a single allocation unit, in bytes.
    pub item_size: usize,
    /// Size of a page, in bytes.
    pub page_size: usize,
}
