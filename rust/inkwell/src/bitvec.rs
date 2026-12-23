//! Fixed-size bit vector. Mirrors `src/util/bitvec.h`.

/// `git_bitvec`: up to 64 bits are stored inline in `u.bits`; longer
/// vectors use the heap array `u.words`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GitBitvec {
    /// Number of 64-bit words when heap-allocated; 0 for inline bits.
    pub length: usize,
    pub u: GitBitvecU,
}

/// The anonymous union in `git_bitvec`.
#[repr(C)]
#[derive(Clone, Copy)]
pub union GitBitvecU {
    pub words: *mut u64,
    pub bits: u64,
}
