//! Object-ID-keyed maps and sets. Replaces `git/oidmap.h` and `git/oidset.h`.

use std::collections::{HashMap, HashSet};

use crate::hash::ObjectId;

pub type Oidmap<V> = HashMap<ObjectId, V>;
pub type Oidset = HashSet<ObjectId>;
