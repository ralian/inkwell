//! Growable strings. Mirrors `src/util/str.h` (the `str` component).

use std::ffi::{c_char, c_uint};

/// `git_str`: a growable, NUL-terminated byte buffer.
///
/// `ptr` holds `size` bytes plus a NUL, in an allocation of `asize` bytes.
/// An unallocated `git_str` points `ptr` at the shared `git_str__initstr`
/// in C, so a zeroed value is not a valid empty `git_str`. `asize == 0`
/// with a non-NULL `ptr` borrows memory it does not own.
#[repr(C)]
#[derive(Debug)]
pub struct GitStr {
    pub ptr: *mut c_char,
    pub asize: usize,
    pub size: usize,
}

/// `git_str_bom_t`: byte order marks recognised at the start of text.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitStrBomT {
    None = 0,
    Utf8 = 1,
    Utf16Le = 2,
    Utf16Be = 3,
    Utf32Le = 4,
    Utf32Be = 5,
}

/// `git_str_text_stats`: character counts used to guess whether data is
/// text or binary.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GitStrTextStats {
    /// BOM found at the start of the text.
    pub bom: GitStrBomT,
    pub nul: c_uint,
    pub cr: c_uint,
    pub lf: c_uint,
    pub crlf: c_uint,
    /// Approximate.
    pub printable: c_uint,
    /// Approximate.
    pub nonprintable: c_uint,
}
