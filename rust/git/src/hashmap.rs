//! Hash tables. Replaces `git/hashmap.h` and `git/khash.h`.

use std::collections::{HashMap, HashSet};

pub type Hashmap<K, V> = HashMap<K, V>;
pub type Hashset<T> = HashSet<T>;
