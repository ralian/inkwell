//! `struct repository_format`: the version and the extensions of a
//! repository.

use std::io;
use std::path::{Path, PathBuf};

use super::SetupError;
use crate::config::{Config, ConfigError, path_from_bytes};
use crate::hash::HashAlgo;

/// `GIT_REPO_VERSION_READ`.
const MAX_VERSION: i32 = 1;

/// What a repository's own `config` says about its layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryFormat {
    /// `core.repositoryFormatVersion`. Without it, the rest has its default.
    pub version: Option<i32>,
    /// `extensions.objectFormat`.
    pub hash_algo: HashAlgo,
    /// `extensions.compatObjectFormat`: objects also have an ID of this kind.
    pub compat_hash_algo: Option<HashAlgo>,
    /// `extensions.refStorage`, such as `files` or `reftable`.
    pub ref_storage: Vec<u8>,
    /// `extensions.objectStorage`, such as `files`.
    pub object_storage: Vec<u8>,
    /// `extensions.partialClone`: the remote that has the missing objects.
    pub partial_clone: Option<Vec<u8>>,
    /// `extensions.preciousObjects`: objects must not be deleted.
    pub precious_objects: bool,
    /// `extensions.worktreeConfig`: each work tree has its own settings.
    pub worktree_config: bool,
    /// `core.bare`, if this repository may say so itself.
    pub bare: Option<bool>,
    /// `core.worktree`, if this repository may say so itself.
    pub worktree: Option<PathBuf>,
}

impl Default for RepositoryFormat {
    fn default() -> Self {
        Self {
            version: None,
            hash_algo: HashAlgo::Sha1,
            compat_hash_algo: None,
            ref_storage: b"files".into(),
            object_storage: b"files".into(),
            partial_clone: None,
            precious_objects: false,
            worktree_config: false,
            bare: None,
            worktree: None,
        }
    }
}

impl RepositoryFormat {
    /// `read_and_verify_repository_format`: read the format, and fail if
    /// git would not open the repository.
    ///
    /// * `git_dir`: the git directory.
    /// * `common_dir`: the directory with `config` in it.
    #[maybe_async::maybe_async]
    pub async fn read(git_dir: &Path, common_dir: &Path) -> Result<Self, SetupError> {
        let config = Config::read_file(&common_dir.join("config")).await?;
        let mut format = Self::from_config(&config.unwrap_or_default())?;
        if format.version.is_none() {
            return Ok(format);
        }
        if format.worktree_config {
            let config = Config::read_file(&git_dir.join("config.worktree")).await?;
            format.set_worktree(&config.unwrap_or_default())?;
        } else if git_dir != common_dir {
            // These are about the main work tree.
            (format.bare, format.worktree) = (None, None);
        }
        Ok(format)
    }

    /// `check_repo_format` and `verify_repository_format`.
    fn from_config(config: &Config) -> Result<Self, SetupError> {
        let Some(version) = config.int("core.repositoryformatversion")? else {
            return Ok(Self::default());
        };
        if version > MAX_VERSION {
            let reason = format!("expected git repo version <= {MAX_VERSION}, found {version}");
            return Err(SetupError::Format(reason));
        }
        let (mut unknown, mut only_v1) = (Vec::new(), Vec::new());
        let names = config.entries().iter();
        for name in names.filter_map(|(key, _)| key.strip_prefix(b"extensions.")) {
            match name {
                b"noop" | b"preciousobjects" | b"partialclone" | b"worktreeconfig" => {}
                b"noop-v1"
                | b"objectformat"
                | b"compatobjectformat"
                | b"refstorage"
                | b"objectstorage"
                | b"relativeworktrees"
                | b"submodulepathconfig" => {
                    only_v1.push(name);
                }
                _ => unknown.push(name),
            }
        }
        let (bad, reason) = if version >= 1 {
            (unknown, "unknown repository extensions found")
        } else {
            (only_v1, "repo version is 0, but v1-only extensions found")
        };
        if !bad.is_empty() {
            let names = bad.join(&b", "[..]);
            let reason = format!("{reason}: {}", names.escape_ascii());
            return Err(SetupError::Format(reason));
        }

        let flag = |key| config.bool(key).map(Option::unwrap_or_default);
        let storage = |key| {
            let value = config.string(key)?;
            Ok::<_, ConfigError>(value.unwrap_or(b"files").to_vec())
        };
        let mut format = Self {
            version: Some(version),
            hash_algo: algo(config, "extensions.objectformat")?.unwrap_or(HashAlgo::Sha1),
            compat_hash_algo: algo(config, "extensions.compatobjectformat")?,
            ref_storage: storage("extensions.refstorage")?,
            object_storage: storage("extensions.objectstorage")?,
            partial_clone: config.string("extensions.partialclone")?.map(Into::into),
            precious_objects: flag("extensions.preciousobjects")?,
            worktree_config: flag("extensions.worktreeconfig")?,
            bare: None,
            worktree: None,
        };
        format.set_worktree(config)?;
        Ok(format)
    }

    /// `read_worktree_config`.
    fn set_worktree(&mut self, config: &Config) -> Result<(), ConfigError> {
        self.bare = config.bool("core.bare")?.or(self.bare);
        let worktree = config.string("core.worktree")?.map(path_from_bytes);
        self.worktree = worktree.or(self.worktree.take());
        Ok(())
    }

    /// Fail with [`io::ErrorKind::Unsupported`] if using the repository needs
    /// something that is not ported.
    pub(super) fn check_supported(&self) -> io::Result<()> {
        let reason = if self.ref_storage != b"files" {
            "extensions.refStorage"
        } else if self.object_storage != b"files" {
            "extensions.objectStorage"
        } else if self.compat_hash_algo.is_some() {
            "extensions.compatObjectFormat"
        } else {
            return Ok(());
        };
        let reason = format!("this value of {reason} is not supported");
        Err(io::Error::new(io::ErrorKind::Unsupported, reason))
    }
}

/// `hash_algo_by_name`.
fn algo(config: &Config, key: &str) -> Result<Option<HashAlgo>, ConfigError> {
    let Some(name) = config.string(key)? else {
        return Ok(None);
    };
    let mut algos = [HashAlgo::Sha1, HashAlgo::Sha256].into_iter();
    let found = algos.find(|algo| algo.name().as_bytes() == name);
    found.map(Some).ok_or_else(|| ConfigError {
        key: key.into(),
        reason: "unknown hash algorithm",
    })
}
