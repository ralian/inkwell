//! The object database, from git's `odb.c`, `object-file.c`, `packfile.c`
//! and `odb/`.
//!
//! [`ObjectStore`] has the calls that [`crate::read_cache`] and
//! [`crate::cache_tree`] make. [`FileStore`] implements it for a git
//! `objects` directory. `plan/odb.md` lists what is ported and where it
//! differs from git.

mod files;
mod loose;
mod pack;
mod prefix;

use std::fmt::Display;
use std::io;

use crate::hash::{HashAlgo, HashCtx, ObjectId};
use crate::zlib::{Flush, Inflater, Status};

pub use files::FileStore;
pub use prefix::OidPrefix;
pub(crate) use prefix::common_digits;

/// An object's type and contents.
type Object = (ObjectType, Vec<u8>);

fn corrupt(message: impl Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

/// The most [`inflate_exact`] allocates before it has seen any output.
const FIRST_ALLOCATION: usize = 1 << 16;

/// Finish a zlib stream that holds exactly `size` bytes.
///
/// * `inflater`: the stream, which may have been started already.
/// * `input`: the rest of the compressed data and whatever follows it.
/// * `out`: what the stream has given so far.
/// * `size`: the expected length of all the output. It is untrusted, so
///   memory use follows the real output instead.
///
/// Returns the output and the input after the end of the stream.
fn inflate_exact<'a>(
    inflater: &mut Inflater,
    mut input: &'a [u8],
    mut out: Vec<u8>,
    size: usize,
) -> io::Result<(Vec<u8>, &'a [u8])> {
    let mut filled = out.len();
    loop {
        if filled > size {
            return Err(corrupt("the data is longer than its header says"));
        }
        if filled == out.len() && filled < size {
            out.resize(size.min(FIRST_ALLOCATION.max(filled.saturating_mul(2))), 0);
        }
        let mut excess = [0];
        let room = match &mut out[filled..] {
            [] => &mut excess[..],
            room => room,
        };
        let progress = inflater
            .inflate(input, room, Flush::None)
            .map_err(corrupt)?;
        filled += progress.produced;
        input = &input[progress.consumed..];
        match progress.status {
            Status::StreamEnd if filled == size => return Ok((out, input)),
            Status::StreamEnd if filled < size => {
                return Err(corrupt("the data is shorter than its header says"));
            }
            _ if progress.produced == 0 && progress.consumed == 0 => {
                return Err(corrupt("the compressed data is truncated"));
            }
            _ => {}
        }
    }
}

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

    /// `type_from_string_gently`: the type with this [`name`](Self::name).
    ///
    /// * `name`: a name from an object header.
    pub fn from_name(name: &[u8]) -> Option<Self> {
        [Self::Commit, Self::Tree, Self::Blob, Self::Tag]
            .into_iter()
            .find(|kind| kind.name().as_bytes() == name)
    }
}

/// `format_object_header`: what precedes the contents in the hash and in
/// a loose object.
fn object_header(kind: ObjectType, data: &[u8]) -> String {
    format!("{} {}\0", kind.name(), data.len())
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
    ctx.update(object_header(kind, data).as_bytes());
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

    /// `odb_for_each_object_ext` with a prefix: the IDs of all stored
    /// objects that start with `prefix`, sorted and without duplicates.
    ///
    /// * `prefix`: the first digits, or none for all objects.
    async fn find_prefix(&self, prefix: &OidPrefix) -> io::Result<Vec<ObjectId>>;

    /// `odb_read_object_info`: the type of `oid`, or `None` if it is not
    /// stored. Unless a store does better, this reads the whole object.
    async fn object_type(&self, oid: &ObjectId) -> io::Result<Option<ObjectType>> {
        Ok(self.read_object(oid).await?.map(|(kind, _)| kind))
    }

    /// `odb_count_objects` with `ODB_COUNT_OBJECTS_APPROXIMATE`: about how
    /// many objects there are, to choose the length of short IDs.
    async fn approximate_count(&self) -> io::Result<usize> {
        let all = OidPrefix::all(self.hash_algo());
        Ok(self.find_prefix(&all).await?.len())
    }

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
