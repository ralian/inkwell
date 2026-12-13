//! Priority queue (binary heap), or LIFO stack when `compare` is NULL.
//! Mirrors `git/prio-queue.h`.

use std::ffi::{c_int, c_uint, c_void};

/// `prio_queue_compare_fn`: orders two queued items; `cb_data` is the
/// queue's [`PrioQueue::cb_data`].
pub type PrioQueueCompareFn =
    Option<unsafe extern "C" fn(one: *const c_void, two: *const c_void, cb_data: *mut c_void) -> c_int>;

/// `struct prio_queue_entry`: a queued item and its insertion counter,
/// which breaks ties so that equal items come out in insertion order.
#[repr(C)]
#[derive(Debug)]
pub struct PrioQueueEntry {
    pub ctr: usize,
    pub data: *mut c_void,
}

/// `struct prio_queue`.
#[repr(C)]
#[derive(Debug)]
pub struct PrioQueue {
    /// `NULL` makes the queue a LIFO stack.
    pub compare: PrioQueueCompareFn,
    pub insertion_ctr: usize,
    pub cb_data: *mut c_void,
    pub alloc: usize,
    /// Number of entries in `array`; the logical size is `prio_queue_size()`,
    /// which also accounts for `get_pending`.
    pub nr_: usize,
    pub array: *mut PrioQueueEntry,
    /// Set when the root was taken but not yet replaced (lazy removal).
    pub get_pending: c_uint,
}
