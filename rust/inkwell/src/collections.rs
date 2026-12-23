//! Collection types used by git and libgit2, as standard-library aliases.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};

use crate::hash::ObjectId;
use crate::oid::GitOid;

pub type Hashmap<K, V> = HashMap<K, V>;
pub type Hashset<T> = HashSet<T>;

pub type Strmap<V> = HashMap<String, V>;
pub type Strintmap = HashMap<String, i32>;
pub type Strset = HashSet<String>;

pub type Oidmap<V> = HashMap<ObjectId, V>;
pub type Oidset = HashSet<ObjectId>;

pub type Strbuf = Vec<u8>;
pub type GitStr = Vec<u8>;

pub type Strvec = Vec<String>;
pub type GitStrarray = Vec<String>;
pub type GitVector<T> = Vec<T>;
pub type GitArray<T> = Vec<T>;

pub type OidArray = Vec<ObjectId>;
pub type GitOidarray = Vec<GitOid>;

pub type PrioQueue<T> = BinaryHeap<T>;
pub type GitPqueue<T> = BinaryHeap<T>;

pub type CbTree<K, V> = BTreeMap<K, V>;
pub type Oidtree = BTreeSet<ObjectId>;
