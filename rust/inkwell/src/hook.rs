//! Finding hooks, from `hook.c`. Running them is not ported.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigEnv, ConfigError, split_key};
use crate::tempfile::fs;

/// A program that git runs at some event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hook {
    /// An executable file in the hooks directory.
    File(PathBuf),
    /// The name of a hook in the configuration, `hook.<name>.event`.
    Configured(Vec<u8>),
}

impl fmt::Display for Hook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => path.display().fmt(f),
            Self::Configured(name) => write!(f, "hook.{}.event", String::from_utf8_lossy(name)),
        }
    }
}

/// `find_hook` and `list_hooks`: a hook that git could run at an event.
///
/// Hooks in the configuration count even if they are disabled.
///
/// * `event`: the event, such as `pre-commit`.
/// * `common_dir`: the directory that has `hooks` in it.
/// * `worktree`: where a relative `core.hooksPath` starts.
/// * `config`: the repository's configuration.
/// * `env`: where the home directory is.
#[maybe_async::maybe_async]
pub async fn find_hook(
    event: &str,
    common_dir: &Path,
    worktree: &Path,
    config: &Config,
    env: &ConfigEnv,
) -> Result<Option<Hook>, ConfigError> {
    let configured = config.entries().iter().find_map(|(key, value)| {
        let (section, name, field) = split_key(key)?;
        let matches = section == b"hook" && field == b"event";
        let matches = matches && value.as_deref() == Some(event.as_bytes());
        name.filter(|_| matches).map(<[u8]>::to_vec)
    });
    if let Some(name) = configured {
        return Ok(Some(Hook::Configured(name)));
    }
    let dir = match config.path("core.hookspath", env).await? {
        Some(dir) => worktree.join(dir),
        None => common_dir.join("hooks"),
    };
    let file = dir.join(event);
    let found = fs::metadata(&file)
        .await
        .is_ok_and(|file| is_executable(&file));
    Ok(found.then_some(Hook::File(file)))
}

#[cfg(unix)]
fn is_executable(file: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&file.permissions()) & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_file: &std::fs::Metadata) -> bool {
    true
}
