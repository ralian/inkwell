//! Which repositories are safe to use without being asked to.

use std::path::Path;

use super::{SetupEnv, SetupError, io_error};
use crate::config::{Config, path_from_bytes, path_to_bytes};
use crate::tempfile::fs;

/// The file system that a directory is on.
#[maybe_async::maybe_async]
pub async fn device(dir: &Path) -> Result<u64, SetupError> {
    let metadata = fs::metadata(dir).await.map_err(io_error(dir))?;
    #[cfg(unix)]
    let device = std::os::unix::fs::MetadataExt::dev(&metadata);
    #[cfg(not(unix))]
    let device = u64::from(metadata.is_dir());
    Ok(device)
}

/// `is_path_owned_by_current_uid`. Always true where there are no user IDs.
#[maybe_async::maybe_async]
async fn is_own(path: &Path, sudo_uid: Option<u32>) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path).await else {
        return false;
    };
    #[cfg(unix)]
    {
        const ROOT: u32 = 0;
        let owner = std::os::unix::fs::MetadataExt::uid(&metadata);
        // SAFETY: it has no preconditions.
        let user = unsafe { libc::geteuid() };
        owner == user || user == ROOT && sudo_uid == Some(owner)
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, sudo_uid);
        true
    }
}

/// `ensure_valid_ownership`: fail unless the user owns the repository or
/// lists it in `safe.directory`.
///
/// * `start`: where the search started, for the entry `.`.
/// * `gitfile`: the file named `.git`, if there is one.
/// * `worktree`: the directory with `.git` in it, if there is one.
/// * `git_dir`: the git directory.
#[maybe_async::maybe_async]
pub async fn check(
    env: &SetupEnv,
    start: &Path,
    gitfile: Option<&Path>,
    worktree: Option<&Path>,
    git_dir: &Path,
) -> Result<(), SetupError> {
    let mut own = !env.distrust_owner;
    for path in [gitfile, worktree, Some(git_dir)].into_iter().flatten() {
        own = own && is_own(path, env.sudo_uid).await;
    }
    if own {
        return Ok(());
    }
    let path = worktree.unwrap_or(git_dir);
    let real = fs::canonicalize(path).await.map_err(io_error(path))?;
    let config = Config::read(&env.config, None).await?;
    let mut safe = false;
    for value in config.all("safe.directory") {
        safe = match value {
            None | Some(b"") => false,
            Some(b"*") => true,
            Some(value) => safe || is_listed(env, start, value, &real).await,
        };
    }
    if safe {
        return Ok(());
    }
    Err(SetupError::DubiousOwnership(real))
}

/// `path_allowlist_apply`: whether an entry of `safe.directory` stands for
/// `path`. One that ends in `/*` stands for everything below a directory.
#[maybe_async::maybe_async]
async fn is_listed(env: &SetupEnv, start: &Path, value: &[u8], path: &Path) -> bool {
    let value = value.strip_prefix(b":(optional)").unwrap_or(value);
    if value == b"." {
        return start == path;
    }
    let Ok(value) = env.config.expand(value) else {
        return false;
    };
    let parent = value.strip_suffix(b"/*");
    let listed = match parent {
        Some(b"") => path_from_bytes(b"/"),
        parent => path_from_bytes(parent.unwrap_or(&value)),
    };
    if !listed.is_absolute() {
        return false;
    }
    let Ok(listed) = fs::canonicalize(&listed).await else {
        return false;
    };
    if parent.is_some() {
        path != listed && path.starts_with(listed)
    } else {
        path == listed
    }
}

/// `get_allowed_bare_repo`: fail if a bare repository was found that
/// `safe.bareRepository` says must be named with `GIT_DIR`.
#[maybe_async::maybe_async]
pub async fn check_bare_allowed(env: &SetupEnv, dir: &Path) -> Result<(), SetupError> {
    let config = Config::read(&env.config, None).await?;
    let explicit = match config.string("safe.barerepository")? {
        None | Some(b"all") => false,
        Some(b"explicit") => true,
        Some(_) => {
            return Err(SetupError::Setting(crate::config::ConfigError {
                key: "safe.barerepository".into(),
                reason: "must be all or explicit",
            }));
        }
    };
    // `is_implicit_bare_repo`: a git directory that is not really bare.
    let path = path_to_bytes(dir);
    let within = |part: &[u8]| path.windows(part.len()).any(|window| window == part);
    let implicit =
        dir.ends_with(".git") || within(b"/.git/worktrees/") || within(b"/.git/modules/");
    if explicit && !implicit {
        return Err(SetupError::BareRepository(dir.into()));
    }
    Ok(())
}
