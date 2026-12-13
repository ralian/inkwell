//! Arrays of object IDs returned by the public API. Mirrors
//! `include/git2/oidarray.h`, implemented by `src/libgit2/oidarray.c`.

use crate::oid::GitOid;

/// `git_oidarray`.
#[repr(C)]
#[derive(Debug)]
pub struct GitOidarray {
    pub ids: *mut GitOid,
    pub count: usize,
}
