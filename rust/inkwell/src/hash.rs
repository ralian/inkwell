//! Object IDs. Mirrors `git/hash.h`.

/// Raw size of a SHA-1 object ID, in bytes (`GIT_SHA1_RAWSZ`).
pub const GIT_SHA1_RAWSZ: usize = 20;
/// Hex size of a SHA-1 object ID (`GIT_SHA1_HEXSZ`).
pub const GIT_SHA1_HEXSZ: usize = 2 * GIT_SHA1_RAWSZ;
/// Raw size of a SHA-256 object ID, in bytes (`GIT_SHA256_RAWSZ`).
pub const GIT_SHA256_RAWSZ: usize = 32;
/// Hex size of a SHA-256 object ID (`GIT_SHA256_HEXSZ`).
pub const GIT_SHA256_HEXSZ: usize = 2 * GIT_SHA256_RAWSZ;
/// Largest raw object ID size of any supported hash (`GIT_MAX_RAWSZ`).
pub const GIT_MAX_RAWSZ: usize = GIT_SHA256_RAWSZ;
/// Largest hex object ID size of any supported hash (`GIT_MAX_HEXSZ`).
pub const GIT_MAX_HEXSZ: usize = GIT_SHA256_HEXSZ;

/// `GIT_HASH_UNKNOWN`: no or unknown hash algorithm.
pub const GIT_HASH_UNKNOWN: u32 = 0;
/// `GIT_HASH_SHA1`.
pub const GIT_HASH_SHA1: u32 = 1;
/// `GIT_HASH_SHA256`.
pub const GIT_HASH_SHA256: u32 = 2;
/// `GIT_HASH_NALGOS`: number of entries in `hash_algos[]`.
pub const GIT_HASH_NALGOS: u32 = GIT_HASH_SHA256 + 1;

/// `struct object_id`: an object ID of any supported hash algorithm.
///
/// The first raw-size bytes of `hash` (20 for SHA-1, 32 for SHA-256) hold
/// the ID. `algo` is one of the `GIT_HASH_*` constants, which index
/// `hash_algos[]`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId {
    pub hash: [u8; GIT_MAX_RAWSZ],
    pub algo: u32,
}
