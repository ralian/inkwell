//! Ordered maps. Replaces `git/cbtree.h`.

use std::collections::BTreeMap;

pub type CbTree<K, V> = BTreeMap<K, V>;
