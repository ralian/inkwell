//! Lists of strings with attached data. Mirrors `git/string-list.h`.

use std::ffi::{c_char, c_int, c_uint, c_void};

/// `compare_strings_fn`: orders two strings, like `strcmp()`.
pub type CompareStringsFn = Option<unsafe extern "C" fn(*const c_char, *const c_char) -> c_int>;

/// `struct string_list_item`: a string and an arbitrary payload.
#[repr(C)]
#[derive(Debug)]
pub struct StringListItem {
    pub string: *mut c_char,
    pub util: *mut c_void,
}

/// `struct string_list`: a growable array of [`StringListItem`]s, either
/// sorted (and searched with `cmp`) or unsorted.
#[repr(C)]
#[derive(Debug)]
pub struct StringList {
    pub items: *mut StringListItem,
    pub nr: usize,
    pub alloc: usize,
    /// Storage for the C bitfield `strdup_strings:1`; use
    /// [`strdup_strings`](Self::strdup_strings).
    pub bitfield: c_uint,
    /// `NULL` means `strcmp()`.
    pub cmp: CompareStringsFn,
}

impl StringList {
    /// Whether the list owns (and duplicates) its strings.
    pub fn strdup_strings(&self) -> bool {
        self.bitfield & 1 != 0
    }

    pub fn set_strdup_strings(&mut self, value: bool) {
        self.bitfield = (self.bitfield & !1) | value as c_uint;
    }
}
