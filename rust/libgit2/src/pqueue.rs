//! Priority queues. Replaces `src/util/pqueue.h`.

use std::collections::BinaryHeap;

pub type GitPqueue<T> = BinaryHeap<T>;
