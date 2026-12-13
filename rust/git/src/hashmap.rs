//! Intrusive chained hash table. Mirrors `git/hashmap.h`.

use std::ffi::{c_int, c_uint, c_void};

/// `struct hashmap_entry`: embedded in each user struct stored in a
/// [`Hashmap`] (usually as the first member).
#[repr(C)]
#[derive(Debug)]
pub struct HashmapEntry {
    /// Next entry in the same bucket.
    pub next: *mut HashmapEntry,
    pub hash: c_uint,
}

/// `hashmap_cmp_fn`: returns 0 if `entry` matches `entry_or_key` (or
/// `keydata`, when given).
pub type HashmapCmpFn = Option<
    unsafe extern "C" fn(
        hashmap_cmp_fn_data: *const c_void,
        entry: *const HashmapEntry,
        entry_or_key: *const HashmapEntry,
        keydata: *const c_void,
    ) -> c_int,
>;

/// `struct hashmap`: a hash table of [`HashmapEntry`] chains.
#[repr(C)]
#[derive(Debug)]
pub struct Hashmap {
    pub table: *mut *mut HashmapEntry,
    pub cmpfn: HashmapCmpFn,
    pub cmpfn_data: *const c_void,
    /// Item count; only valid while `do_count_items` is set.
    pub private_size: c_uint,
    pub tablesize: c_uint,
    pub grow_at: c_uint,
    pub shrink_at: c_uint,
    /// Storage for the C bitfield `do_count_items:1`; use
    /// [`do_count_items`](Self::do_count_items).
    pub bitfield: c_uint,
}

impl Hashmap {
    /// Whether `private_size` is being maintained.
    pub fn do_count_items(&self) -> bool {
        self.bitfield & 1 != 0
    }

    pub fn set_do_count_items(&mut self, value: bool) {
        self.bitfield = (self.bitfield & !1) | value as c_uint;
    }
}

/// `struct hashmap_iter`: iteration state over a [`Hashmap`].
#[repr(C)]
#[derive(Debug)]
pub struct HashmapIter {
    pub map: *mut Hashmap,
    pub next: *mut HashmapEntry,
    pub tablepos: c_uint,
}
