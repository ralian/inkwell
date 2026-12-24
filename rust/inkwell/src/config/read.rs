//! Reading files and what they include.

use std::path::Path;
use std::sync::Arc;

use super::text::parse_file;
use super::{
    Config, ConfigEntry, ConfigEnv, ReadConfigError, is_missing, path_from_bytes, path_to_bytes,
    split_key,
};
use crate::tempfile::fs;
use crate::wildmatch::{CASEFOLD, PATHNAME, wildmatch};

/// `MAX_INCLUDE_DEPTH`.
const MAX_INCLUDE_DEPTH: usize = 10;

/// The repository whose configuration is read.
#[derive(Clone, Copy, Debug)]
pub struct ConfigRepo<'a> {
    /// The git directory, for `includeIf.gitdir:` and `config.worktree`.
    pub git_dir: &'a Path,
    /// The directory with `config` in it. The same as `git_dir`, except in a
    /// linked work tree.
    pub common_dir: &'a Path,
    /// The top of the work tree, for `includeIf.worktree:`.
    pub worktree: Option<&'a Path>,
    /// The branch that `HEAD` points to, without `refs/heads/`, for
    /// `includeIf.onbranch:`.
    pub branch: Option<&'a [u8]>,
    /// `extensions.worktreeConfig`: read `config.worktree` too.
    pub worktree_config: bool,
}

/// How to treat `includeIf.hasconfig:remote.*.url:`, which depends on the
/// settings that are being read.
enum Urls {
    /// Stop there.
    Unknown,
    /// Include the file while looking for the URLs.
    Collecting,
    /// These are the URLs.
    Known(Vec<Vec<u8>>),
}

/// Settings that are being read, from a file or from the environment.
struct Frame {
    file: Option<Arc<Path>>,
    entries: std::vec::IntoIter<ConfigEntry>,
    /// Whether remote URLs are not allowed here.
    forbid_urls: bool,
}

/// The entries of a file, or `None` if it does not exist.
#[maybe_async::maybe_async]
pub(super) async fn read_entries(path: &Path) -> Result<Option<Vec<ConfigEntry>>, ReadConfigError> {
    let data = match fs::read(path).await {
        Err(error) if is_missing(&error) => return Ok(None),
        result => result.map_err(|error| io_error(path, error))?,
    };
    let entries = parse_file(&data).map_err(|line| ReadConfigError::Syntax {
        path: path.into(),
        line,
    })?;
    Ok(Some(entries))
}

fn io_error(path: &Path, error: std::io::Error) -> ReadConfigError {
    let path = path.into();
    ReadConfigError::Io { path, error }
}

fn is_remote_url(key: &[u8]) -> bool {
    split_key(key).is_some_and(|(section, subsection, name)| {
        section == b"remote" && subsection.is_some() && name == b"url"
    })
}

impl Config {
    /// `config_with_options`: read the files of the system, the user and the
    /// repository, then the settings from the environment. Files that do not
    /// exist are skipped, and so are the user's if they may not be read.
    ///
    /// * `env`: the files outside the repository.
    /// * `repo`: the repository. Without one, the result is git's "protected"
    ///   configuration, which a repository cannot change.
    #[maybe_async::maybe_async]
    pub async fn read(
        env: &ConfigEnv,
        repo: Option<&ConfigRepo<'_>>,
    ) -> Result<Self, ReadConfigError> {
        let reader = Reader { env, repo };
        if let Some(entries) = reader.read(&Urls::Unknown).await? {
            return Ok(Self::new(entries));
        }
        let entries = reader.read(&Urls::Collecting).await?.unwrap_or_default();
        let urls = entries.into_iter().filter(|(key, _)| is_remote_url(key));
        let urls = Urls::Known(urls.filter_map(|(_, url)| url).collect());
        Ok(Self::new(reader.read(&urls).await?.unwrap_or_default()))
    }
}

struct Reader<'a> {
    env: &'a ConfigEnv,
    repo: Option<&'a ConfigRepo<'a>>,
}

#[maybe_async::maybe_async]
impl Reader<'_> {
    /// `do_git_config_sequence`. `None` if `urls` are needed but not known.
    async fn read(&self, urls: &Urls) -> Result<Option<Vec<ConfigEntry>>, ReadConfigError> {
        let system = self.env.system.iter().map(|file| (file.clone(), false));
        let global = self.env.global.iter().map(|file| (file.clone(), true));
        let local = self.repo.map(|repo| repo.common_dir.join("config"));
        let worktree = self.repo.filter(|repo| repo.worktree_config);
        let worktree = worktree.map(|repo| repo.git_dir.join("config.worktree"));
        let local = local.into_iter().chain(worktree).map(|file| (file, false));

        let mut all = Vec::new();
        for (file, may_be_denied) in system.chain(global).chain(local) {
            let entries = match read_entries(&file).await {
                Err(ReadConfigError::Io { error, .. })
                    if may_be_denied && error.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    None
                }
                entries => entries?,
            };
            let entries = entries.unwrap_or_default();
            if !self
                .expand(Some(file.into()), entries, urls, &mut all)
                .await?
            {
                return Ok(None);
            }
        }
        let overrides = self.env.overrides.clone();
        let done = self.expand(None, overrides, urls, &mut all).await?;
        Ok(done.then_some(all))
    }

    /// `git_config_include`: append `entries` to `all`, and after each one
    /// that includes a file, the settings of that file. `false` if `urls` are
    /// needed but not known.
    async fn expand(
        &self,
        file: Option<Arc<Path>>,
        entries: Vec<ConfigEntry>,
        urls: &Urls,
        all: &mut Vec<ConfigEntry>,
    ) -> Result<bool, ReadConfigError> {
        let mut frames = vec![Frame {
            file,
            entries: entries.into_iter(),
            forbid_urls: false,
        }];
        while let Some(frame) = frames.last_mut() {
            let Some((key, value)) = frame.entries.next() else {
                frames.pop();
                continue;
            };
            let (file, mut forbid_urls) = (frame.file.clone(), frame.forbid_urls);
            all.push((key.clone(), value.clone()));
            let error = |text: &[u8], reason| ReadConfigError::Include {
                text: text.into(),
                reason,
            };
            if forbid_urls && is_remote_url(&key) {
                let reason = "remote URLs cannot be configured in a file that is \
                              included by includeIf.hasconfig:remote.*.url";
                return Err(error(&key, reason));
            }
            match split_key(&key) {
                Some((section, None, name)) if section == b"include" && name == b"path" => {}
                Some((section, Some(condition), name))
                    if section == b"includeif" && name == b"path" =>
                {
                    match self.condition(file.as_deref(), condition, urls).await {
                        Ok(Some(true)) => {}
                        Ok(Some(false)) => continue,
                        Ok(None) => return Ok(false),
                        Err(reason) => return Err(error(condition, reason)),
                    }
                    forbid_urls |= matches!(urls, Urls::Collecting);
                }
                _ => continue,
            }

            let value = value.ok_or_else(|| error(&key, "the value is missing"))?;
            let path = self.env.expand(&value);
            let path = path_from_bytes(&path.map_err(|reason| error(&value, reason))?);
            let path = match file.as_deref() {
                _ if path.is_absolute() => path,
                Some(file) => file.with_file_name("").join(path),
                None => return Err(error(&value, "relative paths must come from files")),
            };
            let Some(entries) = read_entries(&path).await? else {
                continue;
            };
            if frames.len() > MAX_INCLUDE_DEPTH {
                return Err(error(&value, "too many nested files, maybe in a circle"));
            }
            frames.push(Frame {
                file: Some(path.into()),
                entries: entries.into_iter(),
                forbid_urls,
            });
        }
        Ok(true)
    }

    /// `include_condition_is_true`. `None` if `urls` are needed but not
    /// known. Unknown conditions are false.
    async fn condition(
        &self,
        file: Option<&Path>,
        condition: &[u8],
        urls: &Urls,
    ) -> Result<Option<bool>, &'static str> {
        const HAS_URL: &[u8] = b"hasconfig:remote.*.url:";
        if let Some(pattern) = condition.strip_prefix(HAS_URL) {
            return Ok(match urls {
                Urls::Unknown => None,
                Urls::Collecting => Some(true),
                Urls::Known(urls) => {
                    let mut urls = urls.iter();
                    Some(urls.any(|url| wildmatch(pattern, url, PATHNAME).is_some()))
                }
            });
        }
        let Some(colon) = condition.iter().position(|&byte| byte == b':') else {
            return Ok(Some(false));
        };
        let (kind, pattern) = (&condition[..colon], &condition[colon + 1..]);
        let git_dir = self.repo.map(|repo| repo.git_dir);
        let worktree = self.repo.and_then(|repo| repo.worktree);
        let (path, flags) = match kind {
            b"gitdir" => (git_dir, 0),
            b"gitdir/i" => (git_dir, CASEFOLD),
            b"worktree" => (worktree, 0),
            b"worktree/i" => (worktree, CASEFOLD),
            b"onbranch" => {
                let branch = self.repo.and_then(|repo| repo.branch);
                let pattern = below_dir(pattern.to_vec());
                let matches = |branch| wildmatch(&pattern, branch, PATHNAME).is_some();
                return Ok(Some(branch.is_some_and(matches)));
            }
            b"hostname" => {
                let name = self.env.hostname.as_deref();
                return Ok(Some(
                    name.is_some_and(|name| wildmatch(pattern, name, 0).is_some()),
                ));
            }
            _ => return Ok(Some(false)),
        };
        let Some(path) = path else {
            return Ok(Some(false));
        };
        self.path_matches(file, path, pattern, flags)
            .await
            .map(Some)
    }

    /// `include_by_path`: whether the path matches, with its symbolic links
    /// resolved or as it was given.
    async fn path_matches(
        &self,
        file: Option<&Path>,
        path: &Path,
        pattern: &[u8],
        flags: u32,
    ) -> Result<bool, &'static str> {
        let (pattern, literal) = self.path_pattern(file, pattern).await?;
        let real = fs::canonicalize(path).await;
        let real = real.map_err(|_| "the repository's path cannot be resolved")?;
        let given = std::path::absolute(path).unwrap_or_else(|_| path.into());
        Ok([real, given].iter().any(|path| {
            let path = path_to_bytes(path);
            let Some((dir, rest)) = path.split_at_checked(literal) else {
                return false;
            };
            let same_dir = if flags & CASEFOLD == 0 {
                dir == &pattern[..literal]
            } else {
                dir.eq_ignore_ascii_case(&pattern[..literal])
            };
            same_dir && wildmatch(&pattern[literal..], rest, flags | PATHNAME).is_some()
        }))
    }

    /// `prepare_include_condition_pattern`: the whole pattern, and how much
    /// of it is a directory instead of a pattern.
    async fn path_pattern(
        &self,
        file: Option<&Path>,
        pattern: &[u8],
    ) -> Result<(Vec<u8>, usize), &'static str> {
        if pattern.starts_with(b"./") {
            let file = file.ok_or("relative conditions must come from files")?;
            let file = fs::canonicalize(file).await;
            let file = path_to_bytes(&file.map_err(|_| "the file's path cannot be resolved")?);
            let slash = file.iter().rposition(|&byte| byte == b'/').unwrap_or(0);
            let pattern = [&file[..slash], &pattern[1..]].concat();
            return Ok((below_dir(pattern), slash + 1));
        }
        // Git leaves the pattern alone if the home directory is not known.
        let home = match &self.env.home {
            Some(home) => fs::canonicalize(home).await.ok(),
            None => None,
        };
        let env = ConfigEnv {
            home,
            ..ConfigEnv::default()
        };
        let pattern = env.expand(pattern).unwrap_or_else(|_| pattern.to_vec());
        let anywhere = !path_from_bytes(&pattern).is_absolute();
        let start: &[u8] = if anywhere { b"**/" } else { b"" };
        Ok((below_dir([start, &pattern].concat()), 0))
    }
}

/// `add_trailing_starstar_for_dir`.
fn below_dir(mut pattern: Vec<u8>) -> Vec<u8> {
    if pattern.ends_with(b"/") {
        pattern.extend(b"**");
    }
    pattern
}
