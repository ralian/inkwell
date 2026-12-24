//! Whether git would change the contents of a file when it stores it.
//!
//! The conversions of `convert.c` are not ported. [`Conversion`] has the
//! settings that turn them on, so that a file that needs one is refused
//! instead of being stored differently than git would.

use std::io;
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigEnv, ConfigError};
use crate::parse;
use crate::tempfile::fs;

/// The settings outside the work tree that can convert files. The default is
/// that nothing does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversion {
    /// `core.autocrlf` is `true` or `input`: CRLF becomes LF in text files.
    pub auto_crlf: bool,
    /// `core.safecrlf` is `true`: refuse files that would not come back the
    /// same.
    pub safe_crlf: bool,
    /// The attributes files of the system and the user. They may not exist.
    /// Relative paths start at the top of the work tree.
    pub attributes_files: Vec<PathBuf>,
    /// `attr.tree`: a tree that the attributes come from.
    pub attributes_tree: Option<Vec<u8>>,
}

impl Conversion {
    /// Take the settings from a configuration.
    ///
    /// * `config`: the repository's configuration.
    /// * `env`: where the attributes files of the system and the user are.
    #[maybe_async::maybe_async]
    pub async fn from_config(config: &Config, env: &ConfigEnv) -> Result<Self, ConfigError> {
        let flag = |key: &str, words: &[&str], meaning| match config.value(key) {
            Some(Some(value)) if is_one_of(value, words) => Ok(meaning),
            Some(value) => parse::maybe_bool(value).ok_or_else(|| ConfigError {
                key: key.into(),
                reason: "must be a boolean or one of its special values",
            }),
            None => Ok(false),
        };
        let user = config.path("core.attributesfile", env).await?;
        let user = user.or_else(|| env.global_attributes.clone());
        Ok(Self {
            auto_crlf: flag("core.autocrlf", &["input"], true)?,
            safe_crlf: flag("core.safecrlf", &["warn"], false)?,
            attributes_files: env.system_attributes.iter().cloned().chain(user).collect(),
            attributes_tree: config.string("attr.tree")?.map(<[u8]>::to_vec),
        })
    }

    /// Fail with [`io::ErrorKind::Unsupported`] if there are attributes that
    /// could apply to any file. Empty files have none.
    ///
    /// * `worktree`: the top of the work tree.
    #[maybe_async::maybe_async]
    pub(crate) async fn check_attributes(&self, worktree: &Path) -> io::Result<()> {
        if self.attributes_tree.is_some() {
            return Err(unsupported("attr.tree is not supported"));
        }
        let files = self.attributes_files.iter();
        for file in files.filter(|file| !file.as_os_str().is_empty()) {
            let file = worktree.join(file);
            // Git ignores those that it cannot read, too.
            if fs::metadata(&file).await.is_ok_and(|file| file.len() > 0) {
                let file = file.display();
                return Err(unsupported(format!("attributes are not supported: {file}")));
            }
        }
        Ok(())
    }

    /// Fail with [`io::ErrorKind::Unsupported`] if `core.autocrlf` could
    /// change `data`, or make git refuse it.
    ///
    /// This leaves out only one of git's signs of a binary file, the share of
    /// control characters. Such a file is refused if it has a CRLF.
    pub(crate) fn check_line_endings(&self, data: &[u8]) -> io::Result<()> {
        if !self.auto_crlf {
            return Ok(());
        }
        let after_cr = |(i, &byte): (usize, &u8)| (byte == b'\r').then(|| data.get(i + 1));
        let mut after_crs = data.iter().enumerate().filter_map(after_cr);
        let is_binary = data.contains(&0) || after_crs.any(|next| next != Some(&b'\n'));
        if is_binary {
            return Ok(());
        }
        if data.contains(&b'\r') {
            let reason = "converting CRLF line endings (core.autocrlf) is not supported";
            return Err(unsupported(reason));
        }
        if self.safe_crlf && data.contains(&b'\n') {
            return Err(unsupported("core.safecrlf is not supported"));
        }
        Ok(())
    }
}

fn is_one_of(value: &[u8], words: &[&str]) -> bool {
    let mut words = words.iter();
    words.any(|word| value.eq_ignore_ascii_case(word.as_bytes()))
}

/// An error for a conversion that is not ported.
pub(crate) fn unsupported(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, reason.into())
}
