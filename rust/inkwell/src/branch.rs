//! What belongs to a branch besides its ref, from `branch.c` and `worktree.c`:
//! its upstream, the work trees that use it, and operations that are not
//! finished.

use std::io;
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigError, is_missing, path_from_bytes, set_upstream};
use crate::lockfile::{LockFile, LockOptions};
use crate::tempfile::fs;
use crate::tracking::Tracking;

const BRANCHES: &[u8] = b"refs/heads/";

/// `branch.autoSetupMerge`: when a new branch gets an upstream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoTrack {
    /// `BRANCH_TRACK_NEVER`
    Never,
    /// `BRANCH_TRACK_REMOTE`: if it starts at a remote-tracking branch.
    #[default]
    Remote,
    /// `BRANCH_TRACK_ALWAYS`: if it starts at any branch.
    Always,
    /// `BRANCH_TRACK_SIMPLE`: if it starts at a remote-tracking branch with
    /// the same name.
    Simple,
    /// `BRANCH_TRACK_INHERIT`: it gets the upstream of the branch that it starts
    /// at. Not supported.
    Inherit,
}

impl AutoTrack {
    /// Read `branch.autoSetupMerge`.
    ///
    /// * `config`: the repository's configuration.
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let key = "branch.autosetupmerge";
        Ok(match config.value(key) {
            Some(Some(b"always")) => Self::Always,
            Some(Some(b"inherit")) => Self::Inherit,
            Some(Some(b"simple")) => Self::Simple,
            _ => match config.bool(key)? {
                Some(false) => Self::Never,
                _ => Self::Remote,
            },
        })
    }
}

/// `struct tracking`: what a branch is merged with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// The remote, or `None` if it is a branch of this repository.
    pub remote: Option<Vec<u8>>,
    /// The full name of the ref there.
    pub merge: Vec<u8>,
    /// Whether `git pull` rebases.
    pub rebase: bool,
}

/// Why a branch does not get an upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpstreamError {
    /// Several remotes store something in the ref.
    Ambiguous(Vec<Vec<u8>>),
    /// `branch.autoSetupRebase` has a bad value.
    Config(ConfigError),
}

impl From<ConfigError> for UpstreamError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

impl Upstream {
    /// `setup_tracking`: what a new branch is merged with, or `None` if
    /// nothing.
    ///
    /// * `tracking`: the settings of the remotes.
    /// * `config`: the repository's configuration.
    /// * `branch`: the short name of the new branch.
    /// * `start`: the full name of the ref that it starts at, which has to be a
    ///   branch or a remote-tracking branch.
    /// * `when`: which refs count.
    pub fn of_start(
        tracking: &Tracking,
        config: &Config,
        branch: &[u8],
        start: &[u8],
        when: AutoTrack,
    ) -> Result<Option<Self>, UpstreamError> {
        let mut found = tracking.sources_of(start);
        if found.len() > 1 {
            let remotes = found.into_iter().map(|(remote, _)| remote);
            return Err(UpstreamError::Ambiguous(remotes.collect()));
        }
        let (remote, merge) = match (found.pop(), when) {
            (_, AutoTrack::Never | AutoTrack::Inherit) => return Ok(None),
            (Some((_, merge)), AutoTrack::Simple)
                if merge.strip_prefix(BRANCHES) != Some(branch) =>
            {
                return Ok(None);
            }
            (Some((remote, merge)), _) => (Some(remote), merge),
            (None, AutoTrack::Always) => (None, start.to_vec()),
            (None, _) => return Ok(None),
        };
        // `should_setup_rebase`
        let key = "branch.autosetuprebase";
        let rebase = match config.string(key)? {
            None | Some(b"never") => false,
            Some(b"local") => remote.is_none(),
            Some(b"remote") => remote.is_some(),
            Some(b"always") => true,
            Some(_) => {
                let reason = "must be never, local, remote or always";
                let key = key.into();
                return Err(ConfigError { key, reason }.into());
            }
        };
        Ok(Some(Self {
            remote,
            merge,
            rebase,
        }))
    }

    /// Whether a branch would be its own upstream, which git does not set.
    ///
    /// * `branch`: the short name of the branch.
    pub fn is_itself(&self, branch: &[u8]) -> bool {
        self.remote.is_none() && self.merge.strip_prefix(BRANCHES) == Some(branch)
    }

    /// `install_branch_config`: write `branch.<name>.remote`, `merge` and
    /// `rebase`. The old `remote` and `merge` are replaced.
    ///
    /// * `path`: the configuration file of the repository.
    /// * `branch`: the short name of the branch.
    /// * `options`: how to lock the file.
    #[maybe_async::maybe_async]
    pub async fn save(&self, path: &Path, branch: &[u8], options: &LockOptions) -> io::Result<()> {
        let lock = LockFile::hold(path, options).await;
        let mut lock = lock.map_err(io::Error::other)?;
        let old = match fs::read(lock.locked_path()).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            result => result?,
        };
        let remote = self.remote.as_deref().unwrap_or(b".");
        let new = set_upstream(&old, branch, remote, &self.merge, self.rebase);
        let new = new.map_err(|line| {
            let message = format!("bad config line {line} in file {}", path.display());
            io::Error::new(io::ErrorKind::InvalidData, message)
        })?;
        #[cfg(unix)]
        if let Ok(metadata) = fs::metadata(lock.locked_path()).await {
            fs::set_permissions(lock.path(), metadata.permissions()).await?;
        }
        if let Some(file) = lock.file() {
            fs::write_all(file, &new).await?;
        }
        lock.commit().await
    }

    /// How git shows it: `origin/main`, or the name of a local branch.
    pub fn short_name(&self) -> Vec<u8> {
        let name = self.merge.strip_prefix(BRANCHES).unwrap_or(&self.merge);
        match &self.remote {
            Some(remote) => [remote, &b"/"[..], name].concat(),
            None => name.to_vec(),
        }
    }
}

/// Something that git has begun and not finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// `git merge`
    Merge,
    /// `git am`
    Am,
    /// `git rebase`
    Rebase,
    /// `git cherry-pick`
    CherryPick,
    /// `git revert`
    Revert,
}

#[maybe_async::maybe_async]
impl Operation {
    /// `wt_status_get_state`: what is not finished, or `None`.
    ///
    /// * `git_dir`: the git directory.
    pub async fn find(git_dir: &Path) -> io::Result<Option<Self>> {
        for (file, operation) in [
            ("MERGE_HEAD", Self::Merge),
            ("rebase-apply/applying", Self::Am),
            ("rebase-apply", Self::Rebase),
            ("rebase-merge", Self::Rebase),
            ("CHERRY_PICK_HEAD", Self::CherryPick),
            ("REVERT_HEAD", Self::Revert),
        ] {
            if exists(&git_dir.join(file)).await? {
                return Ok(Some(operation));
            }
        }
        // `sequencer_get_last_command`
        let todo = read_if_exists(&git_dir.join("sequencer/todo")).await?;
        let todo = todo.unwrap_or_default();
        let command = todo.trim_ascii_start().split(u8::is_ascii_whitespace);
        Ok(match command.into_iter().next() {
            Some(b"pick" | b"p") => Some(Self::CherryPick),
            Some(b"revert") => Some(Self::Revert),
            _ => None,
        })
    }
}

/// Whether `git bisect` is running.
///
/// * `git_dir`: the git directory.
#[maybe_async::maybe_async]
pub async fn is_bisecting(git_dir: &Path) -> io::Result<bool> {
    exists(&git_dir.join("BISECT_LOG")).await
}

/// `remove_branch_state`: remove what was noted for the next commit of the
/// branch. Files that cannot be removed are left.
///
/// * `git_dir`: the git directory.
#[maybe_async::maybe_async]
pub async fn remove_branch_state(git_dir: &Path) {
    for name in [
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "SQUASH_MSG",
        "MERGE_HEAD",
        "MERGE_RR",
        "MERGE_MSG",
        "MERGE_MODE",
        "AUTO_MERGE",
    ] {
        let _ = fs::remove_file(&git_dir.join(name)).await;
    }
}

/// `find_shared_symref` for the linked work trees of a repository: the one that
/// has a branch checked out, or is rebasing or bisecting it.
///
/// * `git_dir`: the git directory of the main work tree.
/// * `branch`: the full name of the branch.
#[maybe_async::maybe_async]
pub async fn worktree_using(git_dir: &Path, branch: &[u8]) -> io::Result<Option<PathBuf>> {
    let dir = git_dir.join("worktrees");
    let mut names = match fs::file_names(&dir).await {
        Err(error) if is_missing(&error) => return Ok(None),
        result => result?,
    };
    names.sort();
    let short = branch.strip_prefix(BRANCHES).unwrap_or(branch);
    for name in names {
        let dir = dir.join(name);
        let mut is_used = false;
        for (file, prefix, name) in [
            ("HEAD", &b"ref:"[..], branch),
            ("rebase-merge/head-name", b"", branch),
            ("rebase-apply/head-name", b"", branch),
            ("BISECT_START", b"", short),
        ] {
            let text = read_if_exists(&dir.join(file)).await?;
            let text = text.as_deref().and_then(|text| text.strip_prefix(prefix));
            is_used |= text.is_some_and(|text| text.trim_ascii() == name);
        }
        if is_used {
            let file = read_if_exists(&dir.join("gitdir")).await?;
            let file = path_from_bytes(file.unwrap_or_default().trim_ascii_end());
            let worktree = file.parent().unwrap_or(&dir);
            // With `worktree.useRelativePaths` it starts here.
            let worktree = dir.join(worktree);
            return Ok(Some(std::path::absolute(&worktree).unwrap_or(worktree)));
        }
    }
    Ok(None)
}

#[maybe_async::maybe_async]
async fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path).await {
        Ok(_) => Ok(true),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

#[maybe_async::maybe_async]
async fn read_if_exists(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path).await {
        Ok(data) => Ok(Some(data)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}
