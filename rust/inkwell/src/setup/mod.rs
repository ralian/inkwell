//! Finding the repository that a directory belongs to, from `setup.c`.
//!
//! [`Discovered::find`] looks for it as every git command does when it
//! starts, reads its format and configuration, and [`Discovered::open`] opens
//! it. The process's current directory and environment are not changed.
//! `plan/setup.md` lists what differs from git.

mod format;
mod git_dir;
mod owner;

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::{
    Config, ConfigEnv, ConfigError, ConfigRepo, ReadConfigError, is_missing, path_to_bytes,
};
use crate::convert::Conversion;
use crate::parse;
use crate::read_cache::IndexConfig;
use crate::refs::FileRefOptions;
use crate::repository::Repository;
use crate::tempfile::fs;

pub use format::RepositoryFormat;
pub(crate) use git_dir::is_nonbare_repository;
use git_dir::{common_dir, head_branch, is_git_directory, read_gitfile};

/// Variables that change where a repository has its data or attributes in
/// ways that [`Repository`] cannot follow.
const UNSUPPORTED_VARS: [&str; 9] = [
    "GIT_ATTR_SOURCE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_SHALLOW_FILE",
    "GIT_REF_STORAGE_FORMAT",
    "GIT_REFERENCE_BACKEND",
    "GIT_OBJECT_STORAGE_FORMAT",
];

/// Why no repository can be used.
#[derive(Debug)]
pub enum SetupError {
    /// There is none in the directory or those above it.
    NotFound,
    /// There is none below this directory, which is on another file system.
    MountPoint(PathBuf),
    /// The path in `GIT_DIR` is not a git directory.
    NotRepository(PathBuf),
    /// A file named `.git` does not lead to a repository.
    GitFile {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The repository belongs to another user, whose configuration could run
    /// programs, and `safe.directory` does not list it.
    DubiousOwnership(PathBuf),
    /// `safe.bareRepository` does not allow to find this bare repository.
    BareRepository(PathBuf),
    /// The repository needs a newer git, or its format contradicts itself.
    Format(String),
    /// The configuration cannot be read.
    Config(ReadConfigError),
    /// A setting has a bad value.
    Setting(ConfigError),
    /// An environment variable has a bad value.
    Environment {
        /// Its name.
        name: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A file or directory cannot be used.
    Io {
        /// The file or directory.
        path: PathBuf,
        /// What went wrong.
        error: io::Error,
    },
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => {
                f.write_str("not a git repository (or any of the parent directories): .git")
            }
            Self::MountPoint(dir) => write!(
                f,
                "not a git repository (or any parent up to mount point {})\n\
                 Stopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set).",
                dir.display()
            ),
            Self::NotRepository(path) => write!(f, "not a git repository: '{}'", path.display()),
            Self::GitFile { path, reason } => write!(f, "{reason}: {}", path.display()),
            Self::DubiousOwnership(path) => write!(
                f,
                "detected dubious ownership in repository at '{0}'\n\
                 To add an exception for this directory, add '{0}' to safe.directory \
                 in your global git configuration.",
                path.display()
            ),
            Self::BareRepository(path) => write!(
                f,
                "cannot use bare repository '{}' (safe.bareRepository is 'explicit')",
                path.display()
            ),
            Self::Format(reason) => f.write_str(reason),
            Self::Config(error) => error.fmt(f),
            Self::Setting(error) => error.fmt(f),
            Self::Environment { name, reason } => write!(f, "{name}: {reason}"),
            Self::Io { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}

impl std::error::Error for SetupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(error) => Some(error),
            Self::Setting(error) => Some(error),
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl From<ReadConfigError> for SetupError {
    fn from(error: ReadConfigError) -> Self {
        Self::Config(error)
    }
}

impl From<ConfigError> for SetupError {
    fn from(error: ConfigError) -> Self {
        Self::Setting(error)
    }
}

/// A function for `map_err` that names the path.
fn io_error(path: &Path) -> impl FnOnce(io::Error) -> SetupError {
    let path = path.into();
    move |error| SetupError::Io { path, error }
}

/// What the environment says about the repository.
///
/// The default is an empty environment, without the user's configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupEnv {
    /// `GIT_DIR`: use this git directory instead of looking for one.
    pub git_dir: Option<PathBuf>,
    /// `GIT_WORK_TREE`: the top of the work tree.
    pub worktree: Option<PathBuf>,
    /// `GIT_INDEX_FILE`: the index to use.
    pub index_file: Option<PathBuf>,
    /// `GIT_IMPLICIT_WORK_TREE` is false: with [`Self::git_dir`], do not take
    /// the current directory as the work tree.
    pub no_implicit_worktree: bool,
    /// `GIT_CEILING_DIRECTORIES`: do not look in these directories or above
    /// them, unless the search starts there.
    pub ceilings: Vec<PathBuf>,
    /// `GIT_DISCOVERY_ACROSS_FILESYSTEM`: keep looking on other file systems.
    pub across_filesystems: bool,
    /// `SUDO_UID`: who started `sudo`. For root, their repositories are safe.
    pub sudo_uid: Option<u32>,
    /// `GIT_TEST_ASSUME_DIFFERENT_OWNER`: check `safe.directory` even for the
    /// user's own repositories.
    pub distrust_owner: bool,
    /// Where the configuration is.
    pub config: ConfigEnv,
}

impl SetupEnv {
    /// What git would use with these environment variables.
    ///
    /// Fails if a variable moves a part of the repository that
    /// [`Repository`] expects at its usual place, such as
    /// `GIT_OBJECT_DIRECTORY`.
    ///
    /// * `var`: the value of a variable, usually `|name| std::env::var_os(name)`.
    pub fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Result<Self, SetupError> {
        let is_set = |name: &&str| var(name).is_some_and(|value| !value.is_empty());
        if let Some(name) = UNSUPPORTED_VARS.into_iter().find(is_set) {
            let reason = "this variable is not supported";
            return Err(SetupError::Environment { name, reason });
        }
        let flag = |name, default| {
            let Some(value) = var(name) else {
                return Ok(default);
            };
            let reason = "must be a boolean";
            parse::maybe_bool(Some(value.as_encoded_bytes()))
                .ok_or(SetupError::Environment { name, reason })
        };
        let path = |name| var(name).map(PathBuf::from);
        let ceilings = var("GIT_CEILING_DIRECTORIES").unwrap_or_default();
        let sudo_uid = var("SUDO_UID").and_then(|uid| uid.to_str()?.parse().ok());
        Ok(Self {
            git_dir: path("GIT_DIR"),
            worktree: path("GIT_WORK_TREE"),
            index_file: path("GIT_INDEX_FILE"),
            no_implicit_worktree: !flag("GIT_IMPLICIT_WORK_TREE", true)?,
            ceilings: ceiling_dirs(&ceilings),
            across_filesystems: flag("GIT_DISCOVERY_ACROSS_FILESYSTEM", false)?,
            sudo_uid,
            distrust_owner: flag("GIT_TEST_ASSUME_DIFFERENT_OWNER", false)?,
            config: ConfigEnv::from_vars(var)?,
        })
    }
}

/// `canonicalize_ceiling_entry`: symbolic links are resolved, except in the
/// entries after an empty one. Relative entries are ignored.
fn ceiling_dirs(list: &OsString) -> Vec<PathBuf> {
    let mut resolve = true;
    let dirs = std::env::split_paths(list).filter_map(|dir| {
        if dir.as_os_str().is_empty() {
            resolve = false;
        }
        match dir.is_absolute() {
            true if resolve => dir.canonicalize().ok(),
            absolute => absolute.then_some(dir),
        }
    });
    dirs.collect()
}

/// A repository that was found, but is not open yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovered {
    /// The git directory, absolute and without symbolic links.
    pub git_dir: PathBuf,
    /// The directory with the objects and the configuration: `git_dir`, or
    /// that of the main work tree if this is a linked one.
    pub common_dir: PathBuf,
    /// The index.
    pub index_file: PathBuf,
    /// The top of the work tree, absolute and without symbolic links. `None`
    /// in a bare repository, or inside a git directory.
    pub worktree: Option<PathBuf>,
    /// The directory where the search started, relative to `worktree`: empty,
    /// or with a `/` at the end. `None` if it is outside.
    pub prefix: Option<Vec<u8>>,
    /// The branch that `HEAD` points to, without `refs/heads/`. It may not
    /// have a commit yet. `None` if `HEAD` is detached.
    pub branch: Option<Vec<u8>>,
    /// The repository's format.
    pub format: RepositoryFormat,
    /// All settings that apply to the repository.
    pub config: Config,
    /// The settings that convert files.
    pub conversion: Conversion,
}

/// A git directory with its format, and the work tree that belongs to it.
struct Location {
    git_dir: PathBuf,
    common_dir: PathBuf,
    format: RepositoryFormat,
    worktree: Option<PathBuf>,
}

#[maybe_async::maybe_async]
impl Discovered {
    /// `setup_git_directory`: find the repository of a directory, check that
    /// it is safe to use, and read its configuration.
    ///
    /// * `start`: where to start, usually `.`. Relative paths in `env` are
    ///   relative to it.
    /// * `env`: what the environment says.
    pub async fn find(start: &Path, env: &SetupEnv) -> Result<Self, SetupError> {
        let start = fs::canonicalize(start).await.map_err(io_error(start))?;
        let location = match &env.git_dir {
            Some(git_dir) => {
                let implicit = !env.no_implicit_worktree;
                explicit(&start, &start.join(git_dir), env, implicit).await?
            }
            None => search(&start, env).await?,
        };
        let Location {
            git_dir: given_dir,
            common_dir,
            format,
            worktree,
        } = location;

        let git_dir = fs::canonicalize(&given_dir).await;
        let git_dir = git_dir.map_err(io_error(&given_dir))?;
        let common_dir = fs::canonicalize(&common_dir)
            .await
            .map_err(io_error(&common_dir))?;
        let prefix = worktree.as_ref().and_then(|top| {
            let mut prefix = path_to_bytes(start.strip_prefix(top).ok()?);
            if !prefix.is_empty() {
                prefix.push(b'/');
            }
            Some(prefix)
        });
        // Git has changed to the top by the time it opens the index.
        let base = worktree.as_ref().filter(|_| prefix.is_some());
        let index_file = match &env.index_file {
            Some(file) => base.unwrap_or(&start).join(file),
            None => git_dir.join("index"),
        };
        let branch = if format.ref_storage == b"files" {
            head_branch(&git_dir).await
        } else {
            None
        };
        let repo = ConfigRepo {
            git_dir: &given_dir,
            common_dir: &common_dir,
            worktree: worktree.as_deref(),
            branch: branch.as_deref(),
            worktree_config: format.worktree_config,
        };
        let config = Config::read(&env.config, Some(&repo)).await?;
        Ok(Self {
            conversion: Conversion::from_config(&config, &env.config).await?,
            config,
            git_dir,
            common_dir,
            index_file,
            worktree,
            prefix,
            branch,
            format,
        })
    }

    /// Open the repository with the settings of its configuration.
    ///
    /// Fails if there is no work tree, and with
    /// [`io::ErrorKind::Unsupported`] for what [`Repository::open`] does not
    /// support, and for other storage formats and
    /// `extensions.compatObjectFormat`.
    pub async fn open(&self) -> Result<Repository, SetupError> {
        self.format
            .check_supported()
            .map_err(io_error(&self.git_dir))?;
        let worktree = self.worktree.as_deref().ok_or_else(|| {
            let error = io::Error::other("this operation must be run in a work tree");
            io_error(&self.git_dir)(error)
        })?;
        let index = IndexConfig::from_config(&self.config)?;
        let refs = FileRefOptions::from_config(&self.config, false)?;
        let algo = self.format.hash_algo;
        let repo = Repository::open(&self.git_dir, worktree, algo, index, refs).await;
        let repo = repo.map_err(io_error(&self.git_dir))?;
        let repo = repo.with_index_file(self.index_file.clone());
        Ok(repo.with_conversion(self.conversion.clone()))
    }
}

#[maybe_async::maybe_async]
impl Location {
    async fn read(git_dir: PathBuf) -> Result<Self, SetupError> {
        let common_dir = common_dir(&git_dir).await;
        let common_dir = common_dir.map_err(io_error(&git_dir))?;
        Ok(Self {
            format: RepositoryFormat::read(&git_dir, &common_dir).await?,
            worktree: None,
            git_dir,
            common_dir,
        })
    }
}

/// `repo_discover_explicit_gitdir`: a git directory that was named.
///
/// * `implicit`: whether `start` is the work tree if nothing else says so.
#[maybe_async::maybe_async]
async fn explicit(
    start: &Path,
    git_dir: &Path,
    env: &SetupEnv,
    implicit: bool,
) -> Result<Location, SetupError> {
    let target = match read_gitfile(git_dir).await {
        // The next check says what is wrong with these.
        Err(SetupError::Io { .. }) => None,
        target => target?,
    };
    let git_dir = target.unwrap_or_else(|| git_dir.into());
    if !is_git_directory(&git_dir).await {
        return Err(SetupError::NotRepository(git_dir));
    }
    let mut location = Location::read(git_dir).await?;
    let format = &location.format;
    let worktree = match (&env.worktree, &format.worktree) {
        (Some(worktree), _) => start.join(worktree),
        _ if format.bare == Some(true) => return Ok(location),
        (None, Some(worktree)) => location.git_dir.join(worktree),
        _ if !implicit => return Ok(location),
        _ => start.into(),
    };
    let real = fs::canonicalize(&worktree).await;
    location.worktree = Some(real.map_err(io_error(&worktree))?);
    Ok(location)
}

/// `repo_discovery_find_dir`, and what `repo_discover` does with the result:
/// look in `start` and the directories above it.
#[maybe_async::maybe_async]
async fn search(start: &Path, env: &SetupEnv) -> Result<Location, SetupError> {
    let device = owner::device(start).await?;
    for dir in start.ancestors() {
        if dir != start {
            if env.ceilings.iter().any(|ceiling| ceiling == dir) {
                return Err(SetupError::NotFound);
            }
            if !env.across_filesystems && owner::device(dir).await? != device {
                return Err(SetupError::MountPoint(dir.into()));
            }
        }

        let dot_git = dir.join(".git");
        let target = read_gitfile(&dot_git).await?;
        let gitfile = target.as_ref().map(|_| dot_git.as_path());
        let git_dir = match &target {
            Some(target) => Some(target.clone()),
            None if is_git_directory(&dot_git).await => Some(dot_git.clone()),
            None => None,
        };
        if let Some(git_dir) = git_dir {
            owner::check(env, start, gitfile, Some(dir), &git_dir).await?;
            let mut location = Location::read(git_dir).await?;
            if env.worktree.is_some() || location.format.worktree.is_some() {
                let implicit = !env.no_implicit_worktree;
                return explicit(start, &location.git_dir, env, implicit).await;
            }
            if location.format.bare != Some(true) {
                location.worktree = Some(dir.into());
            }
            return Ok(location);
        }

        if is_git_directory(dir).await {
            owner::check_bare_allowed(env, dir).await?;
            owner::check(env, start, None, None, dir).await?;
            let location = Location::read(dir.into()).await?;
            if env.worktree.is_some() || location.format.worktree.is_some() {
                return explicit(start, dir, env, false).await;
            }
            return Ok(location);
        }
    }
    Err(SetupError::NotFound)
}
