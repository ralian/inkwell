//! Set of object IDs supporting prefix iteration. Mirrors `git/oidtree.h`.

use crate::cbtree::CbTree;
use crate::mem_pool::MemPool;

/// `struct oidtree`: a crit-bit tree of object IDs whose nodes are
/// allocated from `mem_pool`.
#[repr(C)]
#[derive(Debug)]
pub struct Oidtree {
    pub tree: CbTree,
    pub mem_pool: MemPool,
}
