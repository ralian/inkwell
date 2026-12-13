//! Growable byte strings. Mirrors `git/strbuf.h`.

use std::ffi::c_char;

/// `struct strbuf`: a growable, always NUL-terminated byte buffer.
///
/// `buf` holds `len` bytes plus a NUL, in an allocation of `alloc` bytes.
/// An unallocated strbuf (`alloc == 0`) points `buf` at the shared
/// `strbuf_slopbuf` in C, so a zeroed value is not a valid empty strbuf.
#[repr(C)]
#[derive(Debug)]
pub struct Strbuf {
    pub alloc: usize,
    pub len: usize,
    pub buf: *mut c_char,
}
