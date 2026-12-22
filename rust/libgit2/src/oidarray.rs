//! Arrays of object IDs. Replaces `include/git2/oidarray.h`.

use crate::oid::GitOid;

pub type GitOidarray = Vec<GitOid>;
