//! String-keyed maps and sets. Replaces `git/strmap.h`.

use std::collections::{HashMap, HashSet};

pub type Strmap<V> = HashMap<String, V>;
pub type Strintmap = HashMap<String, i32>;
pub type Strset = HashSet<String>;
