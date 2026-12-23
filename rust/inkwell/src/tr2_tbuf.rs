//! Formatted timestamp buffer for trace2. Mirrors `git/trace2/tr2_tbuf.h`.

use std::ffi::c_char;

/// `struct tr2_tbuf`: holds a NUL-terminated formatted time.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Tr2Tbuf {
    pub buf: [c_char; 32],
}
