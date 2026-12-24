//! The paths that a command is limited to, from `pathspec.c` and `dir.c`:
//! `src`, `*.rs`, `:(icase)readme`, `:!target`.
//!
//! [`Pathspec::parse`] reads them and [`Pathspec::matches`] applies them.
//! `plan/pathspec.md` lists what differs from git.

mod matching;
mod parse;

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::{is_missing, path_from_bytes};
use crate::parse::maybe_bool;
use crate::read_cache::{IndexState, worktree_path};
use crate::tempfile::fs;
use crate::verify_path::is_dir_sep;

pub use matching::{MatchKind, Seen, Target};
use parse::{Item, Magic, parse_magic};

/// Why pathspecs cannot be used. `spec` is the one that was given.
#[derive(Debug)]
pub enum PathspecError {
    /// It is empty.
    Empty,
    /// What it says before the path is not allowed.
    Magic {
        /// The pathspec.
        spec: Vec<u8>,
        /// What is wrong with it.
        reason: String,
    },
    /// The variables in [`GlobalMagic`] contradict each other, or have a bad
    /// value.
    Environment(String),
    /// It has `attr:`, which needs git's attributes.
    Attributes {
        /// The pathspec.
        spec: Vec<u8>,
    },
    /// It leads out of the work tree.
    Outside {
        /// The pathspec.
        spec: Vec<u8>,
        /// The top of the work tree.
        worktree: PathBuf,
    },
    /// A directory in it is a symbolic link.
    BeyondSymlink {
        /// The pathspec.
        spec: Vec<u8>,
    },
    /// It leads into a submodule.
    InSubmodule {
        /// The pathspec.
        spec: Vec<u8>,
        /// The path of the submodule.
        submodule: Vec<u8>,
    },
    /// An absolute path could not be resolved.
    Io {
        /// The pathspec.
        spec: Vec<u8>,
        /// What went wrong.
        error: io::Error,
    },
}

impl fmt::Display for PathspecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = String::from_utf8_lossy;
        match self {
            Self::Empty => f.write_str(
                "empty string is not a valid pathspec. \
                 please use . instead if you meant to match all paths",
            ),
            Self::Magic { spec, reason } => write!(f, "{reason} in '{}'", text(spec)),
            Self::Environment(reason) => f.write_str(reason),
            Self::Attributes { spec } => {
                let spec = text(spec);
                write!(f, "{spec}: pathspec magic 'attr' is not supported")
            }
            Self::Outside { spec, worktree } => {
                let (spec, worktree) = (text(spec), worktree.display());
                write!(f, "'{spec}' is outside repository at '{worktree}'")
            }
            Self::BeyondSymlink { spec } => {
                let spec = text(spec);
                write!(f, "pathspec '{spec}' is beyond a symbolic link")
            }
            Self::InSubmodule { spec, submodule } => {
                let (spec, submodule) = (text(spec), text(submodule));
                write!(f, "pathspec '{spec}' is in submodule '{submodule}'")
            }
            Self::Io { spec, error } => write!(f, "{}: {error}", text(spec)),
        }
    }
}

impl std::error::Error for PathspecError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// `get_global_magic`: what applies to every pathspec.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlobalMagic {
    /// `GIT_LITERAL_PATHSPECS`: they are plain paths, without any magic.
    pub literal: bool,
    /// `GIT_GLOB_PATHSPECS`: `:(glob)`, unless one has `:(literal)`.
    pub glob: bool,
    /// `GIT_NOGLOB_PATHSPECS`: `:(literal)`, unless one has `:(glob)`.
    pub noglob: bool,
    /// `GIT_ICASE_PATHSPECS`: `:(icase)`.
    pub icase: bool,
}

impl GlobalMagic {
    /// What git would use with these environment variables.
    ///
    /// * `var`: the value of a variable, usually `|name| std::env::var_os(name)`.
    pub fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Result<Self, PathspecError> {
        let flag = |name: &str| {
            let value = var(name);
            let value = value.map(|value| maybe_bool(Some(value.as_encoded_bytes())));
            let bad = || PathspecError::Environment(format!("{name} must be a boolean"));
            value.unwrap_or(Some(false)).ok_or_else(bad)
        };
        Ok(Self {
            literal: flag("GIT_LITERAL_PATHSPECS")?,
            glob: flag("GIT_GLOB_PATHSPECS")?,
            noglob: flag("GIT_NOGLOB_PATHSPECS")?,
            icase: flag("GIT_ICASE_PATHSPECS")?,
        })
    }

    fn check(self) -> Result<(), PathspecError> {
        let reason = if self.glob && self.noglob {
            "global 'glob' and 'noglob' pathspec settings are incompatible"
        } else if self.literal && (self.glob || self.icase) {
            "global 'literal' pathspec setting is incompatible with all other global pathspec \
             settings"
        } else {
            return Ok(());
        };
        Err(PathspecError::Environment(reason.into()))
    }

    /// The magic of a pathspec together with this.
    fn apply(self, own: Magic) -> Magic {
        Magic {
            literal: own.literal || self.literal || self.noglob && !own.glob,
            glob: own.glob || self.glob && !own.literal,
            icase: own.icase || self.icase,
            ..own
        }
    }
}

/// `struct pathspec`: the paths that a command is limited to.
///
/// The default matches everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pathspec {
    items: Vec<Item>,
}

#[maybe_async::maybe_async]
impl Pathspec {
    /// `parse_pathspec` with `PATHSPEC_PREFER_FULL`. Without any
    /// pathspecs, the result matches everything, even in a subdirectory. If
    /// all of them exclude paths, it matches everything else.
    ///
    /// * `specs`: the pathspecs, as they were given.
    /// * `prefix`: the directory that they are relative to, from
    ///   [`Discovered::prefix`](crate::setup::Discovered::prefix): empty, or
    ///   with a `/` at the end.
    /// * `worktree`: the top of the work tree, without symbolic links.
    /// * `global`: what applies to all of them.
    pub async fn parse<S: AsRef<[u8]>>(
        specs: &[S],
        prefix: &[u8],
        worktree: &Path,
        global: GlobalMagic,
    ) -> Result<Self, PathspecError> {
        if specs.iter().any(|spec| spec.as_ref().is_empty()) {
            return Err(PathspecError::Empty);
        }
        if !specs.is_empty() {
            global.check()?;
        }
        let mut items = Vec::with_capacity(specs.len() + 1);
        for spec in specs {
            items.push(parse_item(spec.as_ref(), prefix, worktree, global).await?);
        }
        if !items.is_empty() && items.iter().all(|item| item.magic.exclude) {
            items.push(parse_item(b".", b"", worktree, global).await?);
        }
        Ok(Self { items })
    }

    /// `PATHSPEC_SYMLINK_LEADING_PATH`: fail if a pathspec leads through a
    /// symbolic link, so that no file it names can be in the work tree.
    ///
    /// * `worktree`: the top of the work tree.
    pub async fn check_symlinks(&self, worktree: &Path) -> Result<(), PathspecError> {
        for item in &self.items {
            let bytes = item.path.iter().enumerate();
            let ends = bytes.filter(|&(_, &byte)| byte == b'/').map(|(end, _)| end);
            for end in ends {
                let dir = worktree_path(worktree, &item.path[..end]);
                match fs::symlink_metadata(&dir).await {
                    Ok(dir) if dir.is_symlink() => {
                        let spec = item.original.clone();
                        return Err(PathspecError::BeyondSymlink { spec });
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        Ok(())
    }

    /// The pathspecs, as they were given, that `git add` complains about:
    /// they matched nothing, and are not the name of a file that exists.
    ///
    /// * `seen`: the marks from [`Self::matches_and_mark`].
    /// * `worktree`: the top of the work tree.
    pub async fn missing(&self, seen: &Seen, worktree: &Path) -> Vec<&[u8]> {
        let mut missing = Vec::new();
        for item in self.unmatched_items(seen) {
            let is_pattern = item.magic.glob || item.magic.icase;
            let path = worktree_path(worktree, &item.path);
            // The top of the work tree may well be empty.
            let exists =
                item.path.is_empty() || !is_pattern && fs::symlink_metadata(&path).await.is_ok();
            if !exists {
                missing.push(&item.original[..]);
            }
        }
        missing
    }
}

impl Pathspec {
    /// `die_path_inside_submodule`: fail if a pathspec leads into a
    /// submodule.
    ///
    /// * `index`: the index, which has the submodules.
    pub fn check_submodules(&self, index: &IndexState) -> Result<(), PathspecError> {
        self.items.iter().try_for_each(|item| {
            let path = item.path.strip_suffix(b"/").unwrap_or(&item.path);
            index.submodule_of(path).map_or(Ok(()), |submodule| {
                Err(PathspecError::InSubmodule {
                    spec: item.original.clone(),
                    submodule: submodule.name.clone(),
                })
            })
        })
    }

    /// Whether there are no pathspecs, so that everything matches.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `common_prefix`: the directory that everything that can match is in:
    /// empty, or with a `/` at the end. The directory itself, or a submodule,
    /// can match too.
    pub fn common_prefix(&self) -> &[u8] {
        let included = self.items.iter().filter(|item| !item.magic.exclude);
        let fixed = included.map(|item| {
            let len = if item.magic.icase {
                item.prefix_len
            } else {
                item.literal_len
            };
            &item.path[..len]
        });
        let common = fixed.reduce(|a, b| {
            let len = a.iter().zip(b).take_while(|(a, b)| a == b).count();
            &a[..len]
        });
        let common = common.unwrap_or_default();
        let end = common.iter().rposition(|&byte| byte == b'/');
        &common[..end.map_or(0, |end| end + 1)]
    }
}

/// `init_pathspec_item`.
#[maybe_async::maybe_async]
async fn parse_item(
    spec: &[u8],
    prefix: &[u8],
    worktree: &Path,
    global: GlobalMagic,
) -> Result<Item, PathspecError> {
    let (own, rest) = if global.literal {
        (Magic::default(), spec)
    } else {
        parse_magic(spec)?
    };
    let magic = global.apply(own);
    let bad = |reason: &str| PathspecError::Magic {
        spec: spec.into(),
        reason: reason.into(),
    };
    if magic.literal && magic.glob {
        return Err(bad("'literal' and 'glob' are incompatible"));
    }

    let (path, prefix_len) = if let Some(len) = own.prefix_len {
        if !prefix.is_empty() || len > rest.len() {
            return Err(bad("invalid parameter for pathspec magic 'prefix'"));
        }
        (rest.to_vec(), len)
    } else if magic.top {
        (rest.to_vec(), 0)
    } else {
        let outside = || PathspecError::Outside {
            spec: spec.into(),
            worktree: worktree.into(),
        };
        let found = if path_from_bytes(rest).is_absolute() {
            let inside = inside_worktree(rest, worktree).await;
            let inside = inside.map_err(|error| PathspecError::Io {
                spec: spec.into(),
                error,
            })?;
            inside.map(|path| (path, 0))
        } else {
            normalize(&[prefix, rest].concat(), prefix.len())
        };
        found.ok_or_else(outside)?
    };
    Ok(Item::new(spec, path, prefix_len, magic))
}

/// `normalize_path_copy_len`: a path without `.`, `..` and extra slashes, and
/// how much of the prefix is left. `None` if it leads above its start.
fn normalize(path: &[u8], prefix_len: usize) -> Option<(Vec<u8>, usize)> {
    let mut normal = Vec::with_capacity(path.len());
    let mut prefix_len = prefix_len;
    for part in path.split_inclusive(|&byte| is_dir_sep(byte)) {
        let is_dir = part.last().is_some_and(|&byte| is_dir_sep(byte));
        match &part[..part.len() - usize::from(is_dir)] {
            b"" | b"." => {}
            b".." => {
                normal.pop()?;
                let parent = normal.iter().rposition(|&byte| byte == b'/');
                normal.truncate(parent.map_or(0, |end| end + 1));
                prefix_len = prefix_len.min(normal.len());
            }
            name => {
                normal.extend(name);
                normal.extend(is_dir.then_some(b'/'));
            }
        }
    }
    Some((normal, prefix_len))
}

/// `abspath_part_inside_repo`: an absolute path relative to the work tree,
/// which it may reach through symbolic links. `None` if it is outside.
#[maybe_async::maybe_async]
async fn inside_worktree(path: &[u8], worktree: &Path) -> io::Result<Option<Vec<u8>>> {
    // `/`, or `C:/` on Windows.
    let root_len = if cfg!(windows) { 3 } else { 1 };
    let (root, rest) = path.split_at(root_len.min(path.len()));
    let Some((rest, _)) = normalize(rest, 0) else {
        return Ok(None);
    };
    let path = [root, &rest].concat();
    let slashes = (root.len()..path.len()).filter(|&i| path[i] == b'/');
    let ends: Vec<_> = slashes.chain([path.len()]).collect();
    let inside = |end: usize| path.get(end + 1..).unwrap_or_default().to_vec();
    if path_from_bytes(root) == worktree {
        return Ok(Some(rest));
    }
    // The work tree itself comes first: a link in it can lead back to it.
    let named = ends
        .iter()
        .find(|&&end| path_from_bytes(&path[..end]) == worktree);
    if let Some(&end) = named {
        return Ok(Some(inside(end)));
    }
    for end in ends {
        match fs::canonicalize(&path_from_bytes(&path[..end])).await {
            Ok(dir) if dir == worktree => return Ok(Some(inside(end))),
            Ok(_) => {}
            Err(error) if is_missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn prefixes_shrink_with_the_path() {
        for (path, prefix_len, expected) in [
            ("a/b/c", 4, Some(("a/b/c", 4))),
            ("a/b/../c", 4, Some(("a/c", 2))),
            ("a/b/../../c", 4, Some(("c", 0))),
            ("a/b/..", 4, Some(("a/", 2))),
            ("a/./b//c/", 2, Some(("a/b/c/", 2))),
            ("a/b/.", 4, Some(("a/b/", 4))),
            ("a/../..", 2, None),
            ("a/../../a", 2, None),
        ] {
            let normal = normalize(path.as_bytes(), prefix_len);
            let expected = expected.map(|(path, len)| (path.as_bytes().to_vec(), len));
            assert_eq!(normal, expected, "{path}");
        }
    }
}
