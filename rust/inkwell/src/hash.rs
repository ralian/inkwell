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

/// `GIT_SHA1_FORMAT_ID`: `"sha1"` as a big-endian `u32`.
pub const GIT_SHA1_FORMAT_ID: u32 = 0x7368_6131;
/// `GIT_SHA256_FORMAT_ID`: `"s256"` as a big-endian `u32`.
pub const GIT_SHA256_FORMAT_ID: u32 = 0x7332_3536;
/// Input block size of SHA-1 and SHA-256 (`GIT_SHA1_BLKSZ`, `GIT_SHA256_BLKSZ`).
pub const GIT_MAX_BLKSZ: usize = 64;

/// `struct git_hash_algo`: a hash algorithm a repository can use.
///
/// SHA-1 hashing here is plain SHA-1, which is what git's
/// `unsafe_hash_algo` selects for checksums such as `csum-file`. It equals
/// SHA1DC's output for every input that is not a collision attack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HashAlgo {
    /// `hash_algos[GIT_HASH_SHA1]`.
    Sha1,
    /// `hash_algos[GIT_HASH_SHA256]`.
    Sha256,
}

impl HashAlgo {
    /// `hash_algo_ptr_by_number`: the algorithm for a `GIT_HASH_*` constant.
    ///
    /// * `id`: [`GIT_HASH_SHA1`] or [`GIT_HASH_SHA256`]; anything else is `None`.
    pub const fn from_id(id: u32) -> Option<Self> {
        match id {
            GIT_HASH_SHA1 => Some(Self::Sha1),
            GIT_HASH_SHA256 => Some(Self::Sha256),
            _ => None,
        }
    }

    /// `hash_algo_by_ptr`: the `GIT_HASH_*` constant, as stored in [`ObjectId::algo`].
    pub const fn id(self) -> u32 {
        match self {
            Self::Sha1 => GIT_HASH_SHA1,
            Self::Sha256 => GIT_HASH_SHA256,
        }
    }

    /// `name`: the name used in config and messages.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }

    /// `format_id`: the ID written into file formats.
    pub const fn format_id(self) -> u32 {
        match self {
            Self::Sha1 => GIT_SHA1_FORMAT_ID,
            Self::Sha256 => GIT_SHA256_FORMAT_ID,
        }
    }

    /// `rawsz`: digest size in bytes.
    pub const fn rawsz(self) -> usize {
        match self {
            Self::Sha1 => GIT_SHA1_RAWSZ,
            Self::Sha256 => GIT_SHA256_RAWSZ,
        }
    }

    /// `hexsz`: digest size in hex digits.
    pub const fn hexsz(self) -> usize {
        2 * self.rawsz()
    }

    /// `blksz`: input block size in bytes.
    pub const fn blksz(self) -> usize {
        GIT_MAX_BLKSZ
    }

    /// `null_oid`: the all-zero object ID of this algorithm.
    pub const fn null_oid(self) -> ObjectId {
        ObjectId {
            hash: [0; GIT_MAX_RAWSZ],
            algo: self.id(),
        }
    }
}

/// `struct git_hash_ctx`: a running hash of either algorithm.
///
/// `git_hash_init` is [`HashCtx::new`], `git_hash_clone` is `Clone`,
/// `git_hash_final_oid` is [`HashCtx::finalize`] and `git_hash_discard`
/// is dropping it. Finalizing takes the context by value, so git's
/// "inactive hash context" `BUG()`s cannot happen.
#[derive(Clone, Debug)]
pub struct HashCtx(Ctx);

#[derive(Clone, Debug)]
enum Ctx {
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
}

impl HashCtx {
    /// `git_hash_init`: an empty hash of `algo`.
    pub fn new(algo: HashAlgo) -> Self {
        use sha2::Digest;
        Self(match algo {
            HashAlgo::Sha1 => Ctx::Sha1(sha1::Sha1::new()),
            HashAlgo::Sha256 => Ctx::Sha256(sha2::Sha256::new()),
        })
    }

    /// The algorithm this context hashes with.
    pub fn algo(&self) -> HashAlgo {
        match self.0 {
            Ctx::Sha1(_) => HashAlgo::Sha1,
            Ctx::Sha256(_) => HashAlgo::Sha256,
        }
    }

    /// `git_hash_update`: hash `data` after what came before.
    pub fn update(&mut self, data: &[u8]) {
        use sha2::Digest;
        match &mut self.0 {
            Ctx::Sha1(h) => h.update(data),
            Ctx::Sha256(h) => h.update(data),
        }
    }

    /// `git_hash_final_oid`: the digest, zero-padded to [`GIT_MAX_RAWSZ`].
    pub fn finalize(self) -> ObjectId {
        use sha2::Digest;
        let mut oid = self.algo().null_oid();
        match self.0 {
            Ctx::Sha1(h) => oid.hash[..GIT_SHA1_RAWSZ].copy_from_slice(&h.finalize()),
            Ctx::Sha256(h) => oid.hash.copy_from_slice(&h.finalize()),
        }
        oid
    }
}

impl ObjectId {
    /// The algorithm of this ID, or `None` for [`GIT_HASH_UNKNOWN`].
    pub const fn hash_algo(&self) -> Option<HashAlgo> {
        HashAlgo::from_id(self.algo)
    }

    /// `oidread`: the ID whose raw bytes start `raw`.
    ///
    /// * `algo`: the hash algorithm of the ID.
    /// * `raw`: at least [`HashAlgo::rawsz`] bytes; `None` if shorter.
    pub fn from_raw(algo: HashAlgo, raw: &[u8]) -> Option<Self> {
        let raw = raw.get(..algo.rawsz())?;
        let mut oid = algo.null_oid();
        oid.hash[..raw.len()].copy_from_slice(raw);
        Some(oid)
    }

    /// `is_null_oid`: whether every byte is zero, whatever the algorithm.
    pub fn is_null(&self) -> bool {
        self.hash == [0; GIT_MAX_RAWSZ]
    }

    /// The meaningful bytes of `hash`: 20 for SHA-1, 32 for SHA-256, and
    /// all of it for an unknown algorithm.
    pub fn as_bytes(&self) -> &[u8] {
        let len = self.hash_algo().map_or(GIT_MAX_RAWSZ, HashAlgo::rawsz);
        &self.hash[..len]
    }
}

/// `oid_to_hex`: the ID in lowercase hex.
impl std::fmt::Display for ObjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_bytes()
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}
