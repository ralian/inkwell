//! Priority queue (binary heap) over a [`GitVector`]. Mirrors
//! `src/util/pqueue.h`.

use crate::vector::GitVector;

/// `git_pqueue`: a [`GitVector`] kept in heap order by its `_cmp`, with
/// extra `GIT_PQUEUE_*` flags in `flags`.
pub type GitPqueue = GitVector;

/// `GIT_PQUEUE_FIXED_SIZE`: the queue keeps only its initial size of
/// highest-priority elements.
pub const GIT_PQUEUE_FIXED_SIZE: u32 = crate::vector::GIT_VECTOR_FLAG_MAX << 1;
