//! Priority queues. Replaces `git/prio-queue.h`.

use std::collections::BinaryHeap;

pub type PrioQueue<T> = BinaryHeap<T>;
