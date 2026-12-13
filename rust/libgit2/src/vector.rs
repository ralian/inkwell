//! Growable array of pointers, optionally sorted. Mirrors `src/util/vector.h`.

use std::ffi::{c_int, c_void};

/// `git_vector_cmp`: orders two elements, like `strcmp()`.
pub type GitVectorCmp = Option<unsafe extern "C" fn(*const c_void, *const c_void) -> c_int>;

/// `GIT_VECTOR_SORTED`: set in [`GitVector::flags`] while the contents are
/// sorted by `_cmp`.
pub const GIT_VECTOR_SORTED: u32 = 1 << 0;

/// `GIT_VECTOR_FLAG_MAX`: the first flag bit free for users of
/// [`GitVector`], such as [`GitPqueue`](crate::pqueue::GitPqueue).
pub const GIT_VECTOR_FLAG_MAX: u32 = 1 << 1;

/// `git_vector`.
#[repr(C)]
#[derive(Debug)]
pub struct GitVector {
    pub _alloc_size: usize,
    pub _cmp: GitVectorCmp,
    pub contents: *mut *mut c_void,
    pub length: usize,
    pub flags: u32,
}
