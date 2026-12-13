//! Arrays of object IDs. Mirrors `git/oid-array.h`.

use std::ffi::c_int;

use crate::hash::ObjectId;

/// `struct oid_array`: a growable array of [`ObjectId`]s, sorted on demand
/// for lookups.
#[repr(C)]
#[derive(Debug)]
pub struct OidArray {
    pub oid: *mut ObjectId,
    pub nr: usize,
    pub alloc: usize,
    pub sorted: c_int,
}
