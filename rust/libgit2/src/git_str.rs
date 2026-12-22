//! Growable strings. The buffer replaces `git_str` from `src/util/str.h`.

use std::ffi::c_uint;

/// `git_str`: a growable byte buffer.
pub type GitStr = Vec<u8>;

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
