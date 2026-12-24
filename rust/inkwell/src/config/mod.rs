//! Git's configuration, from `config.c`.
//!
//! [`ConfigEnv`] says which files and variables to read, [`Config::read`]
//! reads them with everything they include, and [`Config`] looks settings up.
//! `plan/config.md` lists what differs from git.

mod edit;
mod env;
mod read;
mod settings;
mod text;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::parse;
use crate::tempfile::fs;

pub(crate) use edit::set_upstream;
pub use env::ConfigEnv;
pub(crate) use env::hostname;
pub use read::ConfigRepo;

/// A setting as `git config --list -z` prints it: the key, with its section
/// and last part in lower case, and the value. `None` is a key without `=`.
pub type ConfigEntry = (Vec<u8>, Option<Vec<u8>>);

/// A setting that git does not accept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    /// The key.
    pub key: Vec<u8>,
    /// What is wrong with its value.
    pub reason: &'static str,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key.escape_ascii(), self.reason)
    }
}

impl std::error::Error for ConfigError {}

/// Why the configuration could not be read.
#[derive(Debug)]
pub enum ReadConfigError {
    /// A file exists but cannot be read.
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        error: io::Error,
    },
    /// A file has a syntax error.
    Syntax {
        /// The file.
        path: PathBuf,
        /// The line, counted from 1.
        line: usize,
    },
    /// An environment variable is damaged.
    Environment {
        /// Its name.
        name: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// An `include.path` or `includeIf.<condition>.path` cannot be followed.
    Include {
        /// The path or the condition.
        text: Vec<u8>,
        /// Why not.
        reason: &'static str,
    },
}

impl fmt::Display for ReadConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, error } => {
                write!(f, "unable to access '{}': {error}", path.display())
            }
            Self::Syntax { path, line } => {
                write!(f, "bad config line {line} in file {}", path.display())
            }
            Self::Environment { name, reason } => write!(f, "{name}: {reason}"),
            Self::Include { text, reason } => {
                write!(f, "cannot include '{}': {reason}", text.escape_ascii())
            }
        }
    }
}

impl std::error::Error for ReadConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// `struct config_set`: settings in the order git reads them, so that a
/// later one replaces an earlier one with the same key.
///
/// Keys are given as in [`ConfigEntry`]: `core.filemode`, not
/// `core.fileMode`. Only the last value of a key is checked, and only when it
/// is asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    entries: Vec<ConfigEntry>,
}

impl Config {
    /// A configuration with these settings.
    ///
    /// * `entries`: the settings, in the order git reads them.
    pub fn new(entries: Vec<ConfigEntry>) -> Self {
        Self { entries }
    }

    /// `git_config_from_file`: the settings of one file. Files that it
    /// includes are not read.
    ///
    /// * `path`: the file.
    ///
    /// `None` if there is no such file.
    #[maybe_async::maybe_async]
    pub async fn read_file(path: &Path) -> Result<Option<Self>, ReadConfigError> {
        Ok(read::read_entries(path).await?.map(Self::new))
    }

    /// All settings, in the order git reads them.
    pub fn entries(&self) -> &[ConfigEntry] {
        &self.entries
    }

    /// `repo_config_get_value_multi`: every value of a setting that can be
    /// given several times.
    ///
    /// * `key`: the key.
    pub fn all(&self, key: &str) -> impl DoubleEndedIterator<Item = Option<&[u8]>> {
        let matching = self
            .entries
            .iter()
            .filter(move |(k, _)| k == key.as_bytes());
        matching.map(|(_, value)| value.as_deref())
    }

    /// `repo_config_get_value`: the last value of a setting. `Some(None)` is
    /// a key without `=`, and `None` one that is not set.
    ///
    /// * `key`: the key.
    pub fn value(&self, key: &str) -> Option<Option<&[u8]>> {
        self.all(key).next_back()
    }

    /// `repo_config_get_string`: a setting that needs a value.
    ///
    /// * `key`: the key.
    pub fn string(&self, key: &str) -> Result<Option<&[u8]>, ConfigError> {
        self.parsed(key, |value| value.ok_or("the value is missing"))
    }

    /// `repo_config_get_bool`.
    ///
    /// * `key`: the key.
    pub fn bool(&self, key: &str) -> Result<Option<bool>, ConfigError> {
        self.parsed(key, |value| {
            parse::maybe_bool(value).ok_or("must be a boolean")
        })
    }

    /// `repo_config_get_int`.
    ///
    /// * `key`: the key.
    pub fn int(&self, key: &str) -> Result<Option<i32>, ConfigError> {
        self.parsed(key, |value| parse_int(value.unwrap_or_default()))
    }

    /// `repo_config_get_pathname`: a path, which may start with `~`. `None`
    /// also if it starts with `:(optional)` and does not exist.
    ///
    /// * `key`: the key.
    /// * `env`: where the home directory is.
    #[maybe_async::maybe_async]
    pub async fn path(&self, key: &str, env: &ConfigEnv) -> Result<Option<PathBuf>, ConfigError> {
        let Some(value) = self.string(key)? else {
            return Ok(None);
        };
        let required = value.strip_prefix(b":(optional)");
        let path = env.expand(required.unwrap_or(value));
        let path = path_from_bytes(&path.map_err(|reason| ConfigError {
            key: key.into(),
            reason,
        })?);
        if required.is_some() && fs::metadata(&path).await.is_err_and(|e| is_missing(&e)) {
            return Ok(None);
        }
        Ok(Some(path))
    }

    /// The last value of a setting, read with `parse`.
    fn parsed<'a, T>(
        &'a self,
        key: &str,
        parse: impl FnOnce(Option<&'a [u8]>) -> Result<T, &'static str>,
    ) -> Result<Option<T>, ConfigError> {
        let value = self.all(key).next_back().map(parse).transpose();
        value.map_err(|reason| ConfigError {
            key: key.into(),
            reason,
        })
    }
}

fn parse_int(value: &[u8]) -> Result<i32, &'static str> {
    parse::int(value).map_err(|_| "must be a number in range")
}

/// The section, subsection and name of a key.
pub(crate) type SplitKey<'a> = (Vec<u8>, Option<&'a [u8]>, Vec<u8>);

/// `parse_config_key`: the section, the subsection and the name of a key,
/// with those that ignore case in lower case.
pub(crate) fn split_key(key: &[u8]) -> Option<SplitKey<'_>> {
    let first = key.iter().position(|&byte| byte == b'.')?;
    let last = key.iter().rposition(|&byte| byte == b'.')?;
    let subsection = (first < last).then(|| &key[first + 1..last]);
    let lower = |text: &[u8]| text.to_ascii_lowercase();
    Some((lower(&key[..first]), subsection, lower(&key[last + 1..])))
}

/// Whether a file does not exist (`is_missing_file_error`).
pub(crate) fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// A path as git stores it, for the file system.
pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let path = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes);
    #[cfg(not(unix))]
    let path = String::from_utf8_lossy(bytes).into_owned();
    PathBuf::from(path)
}

/// A path of the file system as git writes it.
pub(crate) fn path_to_bytes(path: &Path) -> Vec<u8> {
    let bytes = path.as_os_str().as_encoded_bytes().to_vec();
    #[cfg(windows)]
    let bytes = bytes.iter().map(|&b| if b == b'\\' { b'/' } else { b });
    #[cfg(windows)]
    let bytes = bytes.collect();
    bytes
}
