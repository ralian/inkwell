//! String-keyed maps and sets built on [`Hashmap`]. Mirrors `git/strmap.h`.

use std::ffi::{c_char, c_int, c_uint, c_void};

use crate::hashmap::{Hashmap, HashmapEntry};
use crate::mem_pool::MemPool;

/// `struct strmap`: maps strings to `void *` values.
#[repr(C)]
#[derive(Debug)]
pub struct Strmap {
    pub map: Hashmap,
    /// If set, entries (and keys) are allocated from this pool.
    pub pool: *mut MemPool,
    /// Storage for the C bitfield `strdup_strings:1`; use
    /// [`strdup_strings`](Self::strdup_strings).
    pub bitfield: c_uint,
}

impl Strmap {
    /// Whether the map owns copies of its keys.
    pub fn strdup_strings(&self) -> bool {
        self.bitfield & 1 != 0
    }

    pub fn set_strdup_strings(&mut self, value: bool) {
        self.bitfield = (self.bitfield & !1) | value as c_uint;
    }
}

/// `struct strmap_entry`: one key/value pair of a [`Strmap`].
#[repr(C)]
#[derive(Debug)]
pub struct StrmapEntry {
    pub ent: HashmapEntry,
    pub key: *const c_char,
    pub value: *mut c_void,
}

/// `struct strintmap`: a [`Strmap`] whose values are `int`s stored in the
/// value pointer.
#[repr(C)]
#[derive(Debug)]
pub struct Strintmap {
    pub map: Strmap,
    /// Returned for keys that are not present.
    pub default_value: c_int,
}

/// `struct strset`: a [`Strmap`] used as a set of strings.
#[repr(C)]
#[derive(Debug)]
pub struct Strset {
    pub map: Strmap,
}
