//! Where the configuration is, apart from the repository.

use std::ffi::OsString;
use std::path::PathBuf;

#[cfg(unix)]
use super::path_from_bytes;
use super::text::{canonical_key, parse_parameters};
use super::{ConfigEntry, ReadConfigError, path_to_bytes};
use crate::parse;

/// The files and settings outside the repository.
///
/// [`ConfigEnv::from_vars`] finds what git would use. The default is nothing
/// at all, for programs that do not want the user's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigEnv {
    /// The system's file.
    pub system: Option<PathBuf>,
    /// The user's files, in the order they are read.
    pub global: Vec<PathBuf>,
    /// The settings of `git -c` and `GIT_CONFIG_COUNT`, which are read last.
    pub overrides: Vec<ConfigEntry>,
    /// The system's attributes file. It may not exist.
    pub system_attributes: Option<PathBuf>,
    /// The user's attributes file, unless `core.attributesFile` names
    /// another. It may not exist.
    pub global_attributes: Option<PathBuf>,
    /// The user's ignore file, unless `core.excludesFile` names another. It
    /// may not exist.
    pub global_ignore: Option<PathBuf>,
    /// The home directory, for paths that start with `~/`.
    pub home: Option<PathBuf>,
    /// The name of this computer, for `includeIf.hostname:`.
    pub hostname: Option<Vec<u8>>,
}

impl ConfigEnv {
    /// `git_system_config`, `git_global_config_paths` and
    /// `git_config_from_parameters`: what git uses with these environment
    /// variables.
    ///
    /// The system's files are `/etc/gitconfig`, unless `GIT_CONFIG_SYSTEM` is
    /// set, and `/etc/gitattributes`. A git that was built for another prefix
    /// has them elsewhere.
    ///
    /// * `var`: the value of a variable, usually `|name| std::env::var_os(name)`.
    pub fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Result<Self, ReadConfigError> {
        let path = |name| var(name).map(PathBuf::from);
        let bytes = |name: &str| var(name).map(|value| value.as_encoded_bytes().to_vec());
        let bad = |name: &str, reason| ReadConfigError::Environment {
            name: name.into(),
            reason,
        };

        let flag = |name| match bytes(name) {
            None => Ok(false),
            Some(value) => {
                parse::maybe_bool(Some(&value)).ok_or_else(|| bad(name, "must be a boolean"))
            }
        };
        let no_system = flag("GIT_CONFIG_NOSYSTEM")?;
        let no_system_attributes = flag("GIT_ATTR_NOSYSTEM")?;
        let default = cfg!(unix).then(|| "/etc/gitconfig".into());
        let system_attributes = cfg!(unix).then(|| "/etc/gitattributes".into());
        let system = path("GIT_CONFIG_SYSTEM").or(default);

        let home = path("HOME");
        #[cfg(windows)]
        let home = home.or_else(|| path("USERPROFILE"));
        let xdg = path("XDG_CONFIG_HOME").filter(|dir| !dir.as_os_str().is_empty());
        let xdg = xdg.or_else(|| Some(home.as_ref()?.join(".config")));
        let global_attributes = xdg.as_ref().map(|dir| dir.join("git/attributes"));
        let global_ignore = xdg.as_ref().map(|dir| dir.join("git/ignore"));
        let global = match path("GIT_CONFIG_GLOBAL") {
            Some(file) => vec![file],
            None => {
                let xdg = xdg.map(|dir| dir.join("git/config"));
                let user = home.as_ref().map(|dir| dir.join(".gitconfig"));
                xdg.into_iter().chain(user).collect()
            }
        };

        let mut overrides = Vec::new();
        const COUNT: &str = "GIT_CONFIG_COUNT";
        let count = bytes(COUNT).filter(|count| !count.is_empty());
        let count = count.map_or(Some(0), |count| {
            let count: i32 = str::from_utf8(&count).ok()?.parse().ok()?;
            u32::try_from(count).ok()
        });
        for i in 0..count.ok_or_else(|| bad(COUNT, "bogus count"))? {
            let get = |name: &str| bytes(name).ok_or_else(|| bad(name, "it is not set"));
            let name = format!("GIT_CONFIG_KEY_{i}");
            let key = canonical_key(&get(&name)?).ok_or_else(|| bad(&name, "invalid key"))?;
            overrides.push((key, Some(get(&format!("GIT_CONFIG_VALUE_{i}"))?)));
        }
        const PARAMETERS: &str = "GIT_CONFIG_PARAMETERS";
        let parameters = parse_parameters(&bytes(PARAMETERS).unwrap_or_default());
        overrides.extend(parameters.ok_or_else(|| bad(PARAMETERS, "bogus format"))?);

        Ok(Self {
            system: system.filter(|_| !no_system),
            global,
            overrides,
            system_attributes: system_attributes.filter(|_| !no_system_attributes),
            global_attributes,
            global_ignore,
            home,
            hostname: hostname(),
        })
    }

    /// `interpolate_path`: replace `~` or `~user` at the start of a path.
    ///
    /// * `path`: the path as it was configured.
    pub(crate) fn expand(&self, path: &[u8]) -> Result<Vec<u8>, &'static str> {
        if path.starts_with(b"%(prefix)/") {
            return Err("paths in git's installation are not supported");
        }
        let Some(rest) = path.strip_prefix(b"~") else {
            return Ok(path.to_vec());
        };
        let end = rest.iter().position(|&byte| byte == b'/');
        let (user, rest) = rest.split_at(end.unwrap_or(rest.len()));
        let home = if user.is_empty() {
            self.home.clone()
        } else {
            home_of(user)
        };
        let home = home.ok_or("the home directory is not known")?;
        Ok([&path_to_bytes(&home), rest].concat())
    }
}

/// `getpwnam`: the home directory of a user.
#[cfg(unix)]
fn home_of(user: &[u8]) -> Option<PathBuf> {
    use std::ffi::{CStr, CString};

    let user = CString::new(user).ok()?;
    let mut buffer = vec![0; 1 << 14];
    // SAFETY: `passwd` is plain data, for which zeros are valid. All pointers
    // are valid for the call, `buffer` has the given length, and it outlives
    // `entry`, whose strings are in it.
    let home = unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut found = std::ptr::null_mut();
        libc::getpwnam_r(
            user.as_ptr(),
            &raw mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &raw mut found,
        );
        if found.is_null() || entry.pw_dir.is_null() {
            return None;
        }
        CStr::from_ptr(entry.pw_dir).to_bytes().to_vec()
    };
    Some(path_from_bytes(&home))
}

#[cfg(not(unix))]
fn home_of(_user: &[u8]) -> Option<PathBuf> {
    None
}

/// `gethostname`.
#[cfg(unix)]
pub(crate) fn hostname() -> Option<Vec<u8>> {
    let mut buffer = [0u8; 257];
    // SAFETY: the pointer is valid for the given length, which leaves a zero
    // at the end.
    let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) };
    let len = buffer.iter().position(|&byte| byte == 0)?;
    (result == 0).then(|| buffer[..len].to_vec())
}

#[cfg(not(unix))]
pub(crate) fn hostname() -> Option<Vec<u8>> {
    None
}
