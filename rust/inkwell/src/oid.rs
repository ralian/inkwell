//! Object IDs. Mirrors the public `include/git2/oid.h`, implemented by
//! `src/libgit2/oid.c`.

/// `git_oid_t`: an object ID type. Stored in [`GitOid::type_`] as a byte.
pub type GitOidT = u8;
/// `GIT_OID_SHA1`.
pub const GIT_OID_SHA1: GitOidT = 1;
/// `GIT_OID_SHA256`.
pub const GIT_OID_SHA256: GitOidT = 2;

/// `GIT_OID_SHA1_SIZE`: raw size of a SHA-1 object ID, in bytes.
pub const GIT_OID_SHA1_SIZE: usize = 20;
/// `GIT_OID_SHA1_HEXSIZE`.
pub const GIT_OID_SHA1_HEXSIZE: usize = GIT_OID_SHA1_SIZE * 2;
/// `GIT_OID_SHA256_SIZE`: raw size of a SHA-256 object ID, in bytes.
pub const GIT_OID_SHA256_SIZE: usize = 32;
/// `GIT_OID_SHA256_HEXSIZE`.
pub const GIT_OID_SHA256_HEXSIZE: usize = GIT_OID_SHA256_SIZE * 2;
/// `GIT_OID_MAX_SIZE`: largest raw object ID size of any type.
pub const GIT_OID_MAX_SIZE: usize = GIT_OID_SHA256_SIZE;
/// `GIT_OID_MAX_HEXSIZE`.
pub const GIT_OID_MAX_HEXSIZE: usize = GIT_OID_SHA256_HEXSIZE;

/// `git_oid`: an object ID. The first raw-size bytes of `id` for `type_`
/// hold the ID.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitOid {
    /// C field `type`: one of the `GIT_OID_*` type constants.
    pub type_: GitOidT,
    pub id: [u8; GIT_OID_MAX_SIZE],
}
