//! Arrays of object IDs. Replaces `git/oid-array.h`.

use crate::hash::ObjectId;

pub type OidArray = Vec<ObjectId>;
