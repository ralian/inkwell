//! What can go wrong with a name, and what is odd about one that works.

use std::fmt;
use std::io;

use crate::date::{DateFormat, show_date};
use crate::hash::ObjectId;
use crate::odb::ObjectType;
use crate::refs::RefError;

/// An object that a short ID could mean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The object.
    pub oid: ObjectId,
    /// Its type, or `None` if it cannot be read.
    pub kind: Option<ObjectType>,
    /// The line that git shows for it, such as
    /// `1a2b3c4 commit 2008-02-14 - Subject`.
    pub description: Vec<u8>,
}

/// Why a name does not lead to an object. The texts are git's where git has
/// one.
#[derive(Debug)]
#[non_exhaustive]
pub enum NameError {
    /// `MISSING_OBJECT`: nothing has this name.
    NotFound {
        /// The name, or the part of it before `:`.
        name: Vec<u8>,
    },
    /// `SHORT_NAME_AMBIGUOUS`: the short ID can mean several objects.
    Ambiguous {
        /// The digits.
        digits: Vec<u8>,
        /// The objects: tags first, then commits, trees and blobs.
        candidates: Vec<Candidate>,
    },
    /// The object exists, but it does not lead to one of the right type.
    WrongType {
        /// The object.
        oid: ObjectId,
        /// What was asked for.
        expected: ObjectType,
        /// What the object leads to.
        actual: ObjectType,
    },
    /// The tree or the index does not have the path.
    NoPath {
        /// The path.
        path: Vec<u8>,
        /// What is wrong, as git explains it.
        reason: String,
        /// The name that was probably meant, if there is one.
        suggestion: Option<Vec<u8>>,
    },
    /// There is only an object, but the options ask for a path.
    PathRequired {
        /// The name.
        name: Vec<u8>,
    },
    /// The name has a path relative to the current directory, which is not
    /// in the work tree.
    OutsideWorktree {
        /// The path.
        path: Vec<u8>,
        /// Why not.
        reason: &'static str,
    },
    /// `DANGLING_SYMLINK`: a symbolic link leads to a path that does not
    /// exist.
    DanglingSymlink {
        /// The path that was to be followed.
        path: Vec<u8>,
    },
    /// `SYMLINK_LOOP`: too many symbolic links.
    SymlinkLoop {
        /// The path that was to be followed.
        path: Vec<u8>,
    },
    /// `NOT_DIR`: a file is used as a directory.
    NotDirectory {
        /// The path that was to be followed.
        path: Vec<u8>,
    },
    /// A symbolic link leads out of the tree, so there is no object. Git
    /// reports this as success, with `symlink_path`.
    SymlinkLeavesTree {
        /// The path that was to be followed.
        path: Vec<u8>,
        /// Where it leads: an absolute path, or one relative to the top of
        /// the tree that starts with `..`.
        target: Vec<u8>,
    },
    /// The branch has no upstream branch, or it is not clear where it is
    /// pushed to.
    NoTracking {
        /// Why not.
        reason: String,
    },
    /// The reflog does not go back that far.
    ReflogTooShort {
        /// The ref.
        name: Vec<u8>,
        /// How many entries it has.
        count: usize,
    },
    /// The regular expression is not valid.
    BadPattern {
        /// Why not.
        error: Box<regex::Error>,
    },
    /// Two commits have no best common ancestor, or several.
    NoMergeBase {
        /// The name.
        name: Vec<u8>,
        /// How many there are.
        count: usize,
    },
    /// The name cannot be used for a branch or a tag.
    InvalidRefName {
        /// The full name that it stands for.
        full_name: Vec<u8>,
    },
    /// A ref could not be read.
    Ref(RefError),
    /// An object or the index could not be read.
    Io(io::Error),
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let quoted = |name: &[u8]| format!("'{}'", name.escape_ascii());
        match self {
            Self::NotFound { name } => write!(f, "invalid object name {}", quoted(name)),
            Self::Ambiguous { digits, candidates } => {
                write!(f, "short object ID {} is ambiguous", digits.escape_ascii())?;
                candidates
                    .iter()
                    .try_for_each(|c| write!(f, "\n  {}", c.description.escape_ascii()))
            }
            Self::WrongType {
                oid,
                expected,
                actual,
            } => write!(
                f,
                "{oid}: expected {} type, but the object dereferences to {} type",
                expected.name(),
                actual.name()
            ),
            Self::NoPath {
                reason, suggestion, ..
            } => {
                f.write_str(reason)?;
                let Some(name) = suggestion else {
                    return Ok(());
                };
                write!(f, "; did you mean {}?", quoted(name))
            }
            Self::PathRequired { name } => write!(
                f,
                "<object>:<path> required, only <object> {} given",
                quoted(name)
            ),
            Self::OutsideWorktree { path, reason } => write!(f, "{}: {reason}", quoted(path)),
            Self::DanglingSymlink { path } => {
                write!(f, "{} leads to a path that does not exist", quoted(path))
            }
            Self::SymlinkLoop { path } => {
                write!(f, "{} has too many symbolic links", quoted(path))
            }
            Self::NotDirectory { path } => {
                write!(f, "{} uses a file as a directory", quoted(path))
            }
            Self::SymlinkLeavesTree { path, target } => write!(
                f,
                "{} leads out of the tree, to {}",
                quoted(path),
                quoted(target)
            ),
            Self::NoTracking { reason } => f.write_str(reason),
            Self::ReflogTooShort { name, count: 0 } => {
                write!(f, "log for {} is empty", quoted(name))
            }
            Self::ReflogTooShort { name, count } => {
                write!(f, "log for {} only has {count} entries", quoted(name))
            }
            Self::BadPattern { error } => write!(f, "invalid regular expression: {error}"),
            Self::NoMergeBase { name, count } => {
                write!(f, "{} has {count} merge bases, not one", quoted(name))
            }
            Self::InvalidRefName { full_name } => {
                write!(f, "{} is not a valid name", quoted(full_name))
            }
            Self::Ref(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for NameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BadPattern { error } => Some(error),
            Self::Ref(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<RefError> for NameError {
    fn from(error: RefError) -> Self {
        Self::Ref(error)
    }
}

impl From<io::Error> for NameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Something odd that git prints a warning for.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameWarning {
    /// Several refs have this name, or it is also the ID of an object.
    AmbiguousRef {
        /// The name.
        name: Vec<u8>,
    },
    /// A symbolic ref was ignored, as it leads to no object.
    DanglingRef {
        /// The full name.
        name: Vec<u8>,
    },
    /// A ref was ignored, as it is damaged.
    BrokenRef {
        /// The full name.
        name: Vec<u8>,
    },
    /// The reflog starts after the time that was asked for. The oldest
    /// value is used.
    ReflogTooShort {
        /// The ref.
        name: Vec<u8>,
        /// When the reflog starts, in seconds since the epoch.
        time: u64,
        /// The time zone, as git writes it.
        time_zone: i32,
    },
    /// The reflog does not say what happened after this time.
    ReflogGap {
        /// The full name of the ref.
        name: Vec<u8>,
        /// The time of the last entry before the gap.
        time: u64,
        /// The time zone, as git writes it.
        time_zone: i32,
    },
    /// The last entry of the reflog is not the value of the ref.
    ReflogEnded {
        /// The full name of the ref.
        name: Vec<u8>,
        /// The time of the last entry.
        time: u64,
        /// The time zone, as git writes it.
        time_zone: i32,
    },
}

impl fmt::Display for NameWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let date = |time: &u64, zone: &i32| show_date(*time, *zone, DateFormat::Rfc2822);
        match self {
            Self::AmbiguousRef { name } => {
                write!(f, "refname '{}' is ambiguous.", name.escape_ascii())
            }
            Self::DanglingRef { name } => {
                write!(f, "ignoring dangling symref {}", name.escape_ascii())
            }
            Self::BrokenRef { name } => write!(f, "ignoring broken ref {}", name.escape_ascii()),
            Self::ReflogTooShort {
                name,
                time,
                time_zone,
            } => write!(
                f,
                "log for '{}' only goes back to {}",
                name.escape_ascii(),
                date(time, time_zone)
            ),
            Self::ReflogGap {
                name,
                time,
                time_zone,
            } => write!(
                f,
                "log for ref {} has gap after {}",
                name.escape_ascii(),
                date(time, time_zone)
            ),
            Self::ReflogEnded {
                name,
                time,
                time_zone,
            } => write!(
                f,
                "log for ref {} unexpectedly ended on {}",
                name.escape_ascii(),
                date(time, time_zone)
            ),
        }
    }
}
