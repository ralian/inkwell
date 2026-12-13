//! Arrays of strings returned by the public API. Mirrors
//! `include/git2/strarray.h`, implemented by `src/libgit2/strarray.c`.

use std::ffi::c_char;

/// `git_strarray`.
#[repr(C)]
#[derive(Debug)]
pub struct GitStrarray {
    pub strings: *mut *mut c_char,
    pub count: usize,
}
