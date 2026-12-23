//! The object database as the index sees it: the calls into git's `odb.c`
//! and `object-file.c` that [`crate::read_cache`] and
//! [`crate::cache_tree`] make.
//!
//! The object store itself is not ported yet. [`ObjectStore`] is the seam:
//! whoever has a store implements it.

use std::io;

use crate::hash::{HashAlgo, HashCtx, ObjectId};

/// `enum object_type`, for objects that can be stored loose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectType {
    /// `OBJ_COMMIT`.
    Commit,
    /// `OBJ_TREE`.
    Tree,
    /// `OBJ_BLOB`.
    Blob,
    /// `OBJ_TAG`.
    Tag,
}

impl ObjectType {
    /// `type_name`: the name used in object headers.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
            Self::Tag => "tag",
        }
    }
}

/// `hash_object_file`: the ID of an object, without storing it.
///
/// * `algo`: the repository's hash algorithm.
/// * `kind`: the object's type.
/// * `data`: its contents.
///
/// Like all of [`HashCtx`], SHA-1 here does not detect collision attacks.
pub fn hash_object(algo: HashAlgo, kind: ObjectType, data: &[u8]) -> ObjectId {
    let mut ctx = HashCtx::new(algo);
    ctx.update(format!("{} {}\0", kind.name(), data.len()).as_bytes());
    ctx.update(data);
    ctx.finalize()
}

/// `struct object_database`, reduced to what the index needs.
///
/// With the `async` feature the methods are `async fn`s.
#[allow(async_fn_in_trait)]
#[maybe_async::maybe_async(AFIT)]
pub trait ObjectStore {
    /// `repo->hash_algo`.
    fn hash_algo(&self) -> HashAlgo;

    /// `odb_has_object`: whether `oid` is stored, looking again for new
    /// packs and fetching from a promisor remote if there is one.
    async fn has_object(&self, oid: &ObjectId) -> io::Result<bool>;

    /// `odb_read_object`: the type and contents of `oid`, or `None` if it
    /// is not stored.
    async fn read_object(&self, oid: &ObjectId) -> io::Result<Option<(ObjectType, Vec<u8>)>>;

    /// `odb_write_object`: store `data` and return its ID.
    async fn write_object(&self, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId>;

    /// `repo_has_promisor_remote`: whether objects may be missing because
    /// this is a partial clone.
    fn has_promisor_remote(&self) -> bool {
        false
    }

    /// Whether `lookup_replace_object` maps `oid` to another object
    /// (`refs/replace/`).
    fn is_replaced(&self, _oid: &ObjectId) -> bool {
        false
    }
}
