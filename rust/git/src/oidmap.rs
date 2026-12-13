//! Object-ID-keyed hash map built on [`Hashmap`]. Mirrors `git/oidmap.h`.

use crate::hash::ObjectId;
use crate::hashmap::{Hashmap, HashmapEntry, HashmapIter};

/// `struct oidmap_entry`: embedded as the first member of each user struct
/// stored in an [`Oidmap`].
#[repr(C)]
#[derive(Debug)]
pub struct OidmapEntry {
    /// For the hashmap's own use.
    pub internal_entry: HashmapEntry,
    pub oid: ObjectId,
}

/// `struct oidmap`.
#[repr(C)]
#[derive(Debug)]
pub struct Oidmap {
    pub map: Hashmap,
}

/// `struct oidmap_iter`.
#[repr(C)]
#[derive(Debug)]
pub struct OidmapIter {
    pub h_iter: HashmapIter,
}
