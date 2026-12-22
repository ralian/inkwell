//! Ordered sets of object IDs. Replaces `git/oidtree.h`.

use std::collections::BTreeSet;

use crate::hash::ObjectId;

pub type Oidtree = BTreeSet<ObjectId>;
