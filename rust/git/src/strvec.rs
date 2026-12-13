//! NULL-terminated arrays of strings. Mirrors `git/strvec.h`.

use std::ffi::c_char;

/// `struct strvec`: a growable, NULL-terminated array of owned strings,
/// suitable for passing as `argv`.
///
/// `v` has `nr` entries followed by NULL. An unallocated strvec points `v`
/// at the shared `empty_strvec` in C.
#[repr(C)]
#[derive(Debug)]
pub struct Strvec {
    pub v: *mut *const c_char,
    pub nr: usize,
    pub alloc: usize,
}
