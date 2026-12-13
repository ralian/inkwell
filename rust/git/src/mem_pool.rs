//! Arena allocator. Mirrors `git/mem-pool.h`.

use std::ffi::c_char;

/// `struct mp_block`: one block of a [`MemPool`]. The block's memory
/// follows the header as a flexible array (`space`).
#[repr(C)]
#[derive(Debug)]
pub struct MpBlock {
    pub next_block: *mut MpBlock,
    pub next_free: *mut c_char,
    pub end: *mut c_char,
    /// `uintmax_t space[FLEX_ARRAY]`.
    pub space: [u64; 0],
}

/// `struct mem_pool`: allocates from a chain of [`MpBlock`]s and frees
/// everything at once.
#[repr(C)]
#[derive(Debug)]
pub struct MemPool {
    /// The most recently allocated block; earlier blocks follow `next_block`.
    pub mp_block: *mut MpBlock,
    /// Size of new blocks.
    pub block_alloc: usize,
    /// Total bytes allocated by the pool.
    pub pool_alloc: usize,
}
