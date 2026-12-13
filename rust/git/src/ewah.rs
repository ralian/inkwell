//! EWAH-compressed and plain bitmaps. Mirrors `git/ewah/ewok.h`, the
//! header for the `ewah/bitmap`, `ewah/ewah_bitmap` and `ewah/ewah_rlw`
//! components.

use std::ffi::c_int;

/// `eword_t`: the word type of all bitmaps.
pub type Eword = u64;

/// `BITS_IN_EWORD`.
pub const BITS_IN_EWORD: usize = Eword::BITS as usize;

/// `struct ewah_bitmap`: a run-length-compressed bitmap.
#[repr(C)]
#[derive(Debug)]
pub struct EwahBitmap {
    pub buffer: *mut Eword,
    /// Words in use.
    pub buffer_size: usize,
    /// Words allocated.
    pub alloc_size: usize,
    /// Number of bits the bitmap represents.
    pub bit_size: usize,
    /// The current running-length word, inside `buffer`.
    pub rlw: *mut Eword,
}

/// `struct ewah_iterator`: decompresses an [`EwahBitmap`] word by word.
#[repr(C)]
#[derive(Debug)]
pub struct EwahIterator {
    pub buffer: *const Eword,
    pub buffer_size: usize,
    pub pointer: usize,
    pub compressed: Eword,
    pub literals: Eword,
    pub rl: Eword,
    pub lw: Eword,
    pub b: c_int,
}

/// `struct ewah_or_iterator`: iterates the bitwise OR of several bitmaps.
#[repr(C)]
#[derive(Debug)]
pub struct EwahOrIterator {
    pub its: *mut EwahIterator,
    pub nr: usize,
}

/// `struct bitmap`: an uncompressed bitmap.
#[repr(C)]
#[derive(Debug)]
pub struct Bitmap {
    pub words: *mut Eword,
    pub word_alloc: usize,
}
