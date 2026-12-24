//! Refs, from git's `refs.c` and `refs/`.
//!
//! [`RefStore`] is what code that needs refs is written against.
//! [`FileRefStore`] implements it for the files in a git directory. Names
//! are full names, such as `HEAD` or `refs/heads/main`, as bytes.
//! `plan/refs.md` lists what is ported and where it differs from git.

mod files;
mod name;
mod packed;
mod reflog;

use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::hash::{HashAlgo, ObjectId};
use crate::lockfile::LockError;

pub use files::{FileRefOptions, FileRefStore, LogRefs};
pub use name::{
    NameRules, check_refname_format, check_store_name, is_pseudo_ref, is_root_ref_syntax,
    refname_is_safe,
};
pub use reflog::{RefLog, ReflogEntry};

/// `SYMREF_MAXDEPTH`: how many refs [`resolve_ref`] reads before giving up.
const MAX_SYMREF_DEPTH: usize = 5;

/// What a ref contains.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefValue {
    /// The ID of an object.
    Id(ObjectId),
    /// The name of another ref, which may not exist.
    Symbolic(Vec<u8>),
}

/// `struct reference`: a ref found by [`RefStore::list_refs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ref {
    /// The full name.
    pub name: Vec<u8>,
    /// What it contains.
    pub value: RefValue,
    /// The object that the annotated tag in `value` leads to, if the store
    /// has it on record. `None` says nothing about the object.
    pub peeled: Option<ObjectId>,
}

/// The result of [`RefStore::list_refs`].
#[derive(Debug, Default)]
pub struct RefList {
    /// The refs, sorted by name.
    pub refs: Vec<Ref>,
    /// Why others could not be read, or have names that are not allowed.
    /// Git leaves these out, with a warning at most.
    pub problems: Vec<RefError>,
}

/// What an update expects to find: git's `old_oid` and `old_target`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Expected {
    /// Anything, or no ref.
    #[default]
    Any,
    /// No ref: git's null `old_oid`.
    Missing,
    /// This value.
    Value(RefValue),
}

/// What an update does: git's `new_oid` and `new_target`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Only check [`RefUpdate::expected`]: `ref_transaction_verify`.
    Verify,
    /// Create the ref or give it a new value.
    Set(RefValue),
    /// Delete the ref and its reflog. A ref that does not exist is no
    /// error unless [`RefUpdate::expected`] says so.
    Delete,
}

/// `struct ref_update`: a change to one ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefUpdate {
    /// The full name.
    pub name: Vec<u8>,
    /// What to do.
    pub change: Change,
    /// What must be there now.
    pub expected: Expected,
    /// If `name` is a symbolic ref, update the ref it leads to. `false` is
    /// `REF_NO_DEREF`: update `name` itself.
    pub follow: bool,
    /// What to write to the reflog, or `None` to write nothing
    /// (`REF_SKIP_CREATE_REFLOG`).
    pub log: Option<RefLog>,
}

impl RefUpdate {
    /// An update that follows symbolic refs and expects nothing.
    ///
    /// * `name`: the full name.
    /// * `change`: what to do.
    /// * `log`: what to write to the reflog.
    pub fn new(name: impl Into<Vec<u8>>, change: Change, log: Option<RefLog>) -> Self {
        Self {
            name: name.into(),
            change,
            expected: Expected::Any,
            follow: true,
            log,
        }
    }

    /// The same update, if the ref is as `expected`.
    ///
    /// * `expected`: what must be there now.
    pub fn expecting(self, expected: Expected) -> Self {
        Self { expected, ..self }
    }
}

/// `struct ref_store`: the refs of a repository and their reflogs.
///
/// With the `async` feature the methods are `async fn`s.
#[allow(async_fn_in_trait)]
#[maybe_async::maybe_async(AFIT)]
pub trait RefStore {
    /// `repo->hash_algo`.
    fn hash_algo(&self) -> HashAlgo;

    /// `refs_read_raw_ref`: what the ref `name` contains, without following
    /// it, or `None` if it does not exist.
    ///
    /// * `name`: the full name.
    async fn read_ref(&self, name: &[u8]) -> Result<Option<RefValue>, RefError>;

    /// `refs_for_each_ref_ext`: the refs below `refs/`, without following
    /// them. `HEAD` and others at the top are not listed.
    ///
    /// * `prefix`: how the names must start. It need not end in `/`.
    ///
    /// Whether the objects exist is not checked.
    async fn list_refs(&self, prefix: &[u8]) -> Result<RefList, RefError>;

    /// `ref_transaction_commit`: make all of the changes, or none if one of
    /// them is not possible.
    ///
    /// * `updates`: the changes. No ref may be changed twice, also not
    ///   through a symbolic ref.
    ///
    /// Everything is checked before the first change. An [`RefError::Io`]
    /// after that, or a crash, can leave some of the changes made.
    ///
    /// A store that cannot see the objects does not check that they exist,
    /// nor that branches point to commits.
    async fn update_refs(&self, updates: &[RefUpdate]) -> Result<(), RefError>;

    /// `refs_for_each_reflog_ent`: the reflog of `name`, oldest entry first,
    /// or `None` if it has none. Lines that are damaged are left out, as in
    /// git.
    ///
    /// * `name`: the full name. Symbolic refs have their own reflog.
    async fn read_reflog(&self, name: &[u8]) -> Result<Option<Vec<ReflogEntry>>, RefError>;
}

/// Where a name leads: see [`resolve_ref`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRef {
    /// The last ref, which is not symbolic.
    pub name: Vec<u8>,
    /// The object it points to, or `None` if it does not exist, such as the
    /// branch of a repository without commits.
    pub oid: Option<ObjectId>,
}

/// `refs_resolve_ref_unsafe`: follow symbolic refs from `name`.
///
/// * `store`: where to read the refs.
/// * `name`: the full name to start from.
#[maybe_async::maybe_async]
pub async fn resolve_ref(store: &impl RefStore, name: &[u8]) -> Result<ResolvedRef, RefError> {
    let mut current = name.to_vec();
    for _ in 0..MAX_SYMREF_DEPTH {
        let oid = match store.read_ref(&current).await? {
            Some(RefValue::Symbolic(target)) => {
                current = target;
                continue;
            }
            Some(RefValue::Id(oid)) => Some(oid),
            None => None,
        };
        return Ok(ResolvedRef { name: current, oid });
    }
    Err(RefError::TooDeep {
        name: name.to_vec(),
    })
}

/// Why refs could not be read or updated: `enum ref_transaction_error`, and
/// the failures that git describes only in a message.
///
/// `name` is the ref that the caller named, even if a symbolic ref led
/// somewhere else.
#[derive(Debug)]
#[non_exhaustive]
pub enum RefError {
    /// The name is not allowed; see [`check_store_name`].
    InvalidName {
        /// The name.
        name: Vec<u8>,
    },
    /// The update makes no sense, whatever the ref contains.
    InvalidUpdate {
        /// The ref.
        name: Vec<u8>,
        /// What is wrong with the update.
        reason: &'static str,
    },
    /// The ref exists, but its contents are damaged.
    Broken {
        /// The ref.
        name: Vec<u8>,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// Too many symbolic refs lead from one to the next, or they form a
    /// loop.
    TooDeep {
        /// The ref.
        name: Vec<u8>,
    },
    /// The ref could not be locked. [`LockError::is_held`] tells whether
    /// trying again later can help.
    Locked {
        /// The ref.
        name: Vec<u8>,
        /// Why not.
        error: LockError,
    },
    /// `REF_TRANSACTION_ERROR_NAME_CONFLICT`: one name is a directory of the
    /// other, such as `refs/heads/a` and `refs/heads/a/b`.
    Conflict {
        /// The ref to be created.
        name: Vec<u8>,
        /// The ref in its way, which exists or is part of the same update.
        other: Vec<u8>,
    },
    /// The updates change this ref twice.
    Duplicate {
        /// The ref.
        name: Vec<u8>,
    },
    /// `REF_TRANSACTION_ERROR_CREATE_EXISTS`: expected no ref.
    Exists {
        /// The ref.
        name: Vec<u8>,
    },
    /// `REF_TRANSACTION_ERROR_NONEXISTENT_REF`: expected a ref.
    Missing {
        /// The ref.
        name: Vec<u8>,
    },
    /// `REF_TRANSACTION_ERROR_INCORRECT_OLD_VALUE`: expected another value.
    Changed {
        /// The ref.
        name: Vec<u8>,
        /// What it contains.
        actual: RefValue,
        /// What the update expected.
        expected: RefValue,
    },
    /// The new value is an object that is not stored. Only stores that can
    /// see the objects report this, such as
    /// [`Repository`](crate::repository::Repository).
    MissingObject {
        /// The ref.
        name: Vec<u8>,
        /// The object.
        oid: ObjectId,
    },
    /// The new value of a branch or `HEAD` is not a commit. Reported like
    /// [`Self::MissingObject`].
    NotCommit {
        /// The ref.
        name: Vec<u8>,
        /// The object.
        oid: ObjectId,
    },
    /// Whether the new value is right could not be found out.
    Object {
        /// The ref.
        name: Vec<u8>,
        /// The object.
        oid: ObjectId,
        /// Why it could not be read.
        error: io::Error,
    },
    /// The `reference-transaction` hook refused the updates.
    Hook {
        /// What was going on: `preparing`, or `prepared` when everything was
        /// locked and checked.
        phase: &'static str,
        /// Why hooks could not be started, if that is the reason.
        problems: Vec<String>,
    },
    /// Reading or writing a file failed.
    Io {
        /// The file.
        path: PathBuf,
        /// The error.
        error: io::Error,
    },
}

impl fmt::Display for RefValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Id(oid) => oid.fmt(f),
            Self::Symbolic(target) => write!(f, "ref: {}", target.escape_ascii()),
        }
    }
}

impl fmt::Display for RefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let quoted = |name: &[u8]| format!("'{}'", name.escape_ascii());
        match self {
            Self::InvalidName { name } => write!(f, "invalid ref name {}", quoted(name)),
            Self::InvalidUpdate { name, reason } => {
                write!(f, "cannot update ref {}: {reason}", quoted(name))
            }
            Self::Broken { name, reason } => {
                write!(f, "ref {} is broken: {reason}", quoted(name))
            }
            Self::TooDeep { name } => {
                write!(f, "too many symbolic refs from {}", quoted(name))
            }
            Self::Locked { name, error } => {
                write!(f, "cannot lock ref {}: {error}", quoted(name))
            }
            Self::Conflict { name, other } => write!(
                f,
                "cannot create ref {}: it conflicts with {}",
                quoted(name),
                quoted(other)
            ),
            Self::Duplicate { name } => {
                write!(f, "multiple updates for ref {}", quoted(name))
            }
            Self::Exists { name } => write!(f, "ref {} already exists", quoted(name)),
            Self::Missing { name } => write!(f, "ref {} does not exist", quoted(name)),
            Self::Changed {
                name,
                actual,
                expected,
            } => write!(
                f,
                "ref {} is at {actual} but expected {expected}",
                quoted(name)
            ),
            Self::MissingObject { name, oid } => {
                write!(f, "cannot set ref {}: no object {oid}", quoted(name))
            }
            Self::NotCommit { name, oid } => {
                write!(f, "cannot set ref {}: {oid} is not a commit", quoted(name))
            }
            Self::Object { name, oid, error } => {
                write!(f, "cannot set ref {} to {oid}: {error}", quoted(name))
            }
            Self::Hook { phase, problems } => {
                let reason = "update aborted by the reference-transaction hook";
                write!(f, "in '{phase}' phase, {reason}")?;
                problems.iter().try_for_each(|line| write!(f, "\n{line}"))
            }
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}

impl std::error::Error for RefError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Locked { error, .. } => Some(error),
            Self::Object { error, .. } | Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// `parse_oid_hex_algop`: the ID that `text` starts with, and the rest.
fn parse_oid(algo: HashAlgo, text: &[u8]) -> Option<(ObjectId, &[u8])> {
    let (hex, rest) = text.split_at_checked(algo.hexsz())?;
    let mut oid = algo.null_oid();
    crate::hex_ll::hex_to_bytes(&mut oid.hash[..algo.rawsz()], hex)?;
    Some((oid, rest))
}
