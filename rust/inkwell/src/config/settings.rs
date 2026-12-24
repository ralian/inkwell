//! Settings of other modules, taken from the configuration.

use std::time::Duration;

use super::{Config, ConfigError, parse_int};
use crate::lockfile::Retry;
use crate::parse;
use crate::read_cache::IndexConfig;
use crate::refs::{FileRefOptions, LogRefs};
use crate::tempfile::SharedRepository;

impl IndexConfig {
    /// `git_default_core_config` and `prepare_repo_settings`, as far as the
    /// index needs them. The environment variables `GIT_INDEX_VERSION` and
    /// `GIT_ALLOW_NULL_SHA1` are left to the caller.
    ///
    /// * `config`: the repository's configuration.
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let mut index = Self::default();
        let set = |key, setting: &mut bool| {
            config.bool(key).map(|value| {
                *setting = value.unwrap_or(*setting);
            })
        };
        set("core.filemode", &mut index.trust_executable_bit)?;
        set("core.symlinks", &mut index.has_symlinks)?;
        set("core.ignorecase", &mut index.ignore_case)?;
        set("core.ignorestat", &mut index.assume_unchanged)?;
        set("core.trustctime", &mut index.stat.trust_ctime)?;
        set("core.usenanosec", &mut index.stat.use_nanosec)?;
        set("core.protecthfs", &mut index.paths.hfs)?;
        set("core.protectntfs", &mut index.paths.ntfs)?;
        let check_stat = config.parsed("core.checkstat", |value| match value {
            Some(value) if value.eq_ignore_ascii_case(b"default") => Ok(true),
            Some(value) if value.eq_ignore_ascii_case(b"minimal") => Ok(false),
            _ => Err("must be default or minimal"),
        })?;
        index.stat.check_stat = check_stat.unwrap_or(index.stat.check_stat);
        let max_len = config.int("index.maxpathlen")?;
        if let Some(max_len) = max_len {
            index.paths.max_len = usize::try_from(max_len).map_err(|_| ConfigError {
                key: "index.maxpathlen".into(),
                reason: "must be a number in range",
            })?;
        }

        if config.bool("feature.manyfiles")? == Some(true) {
            index.index_version = Some(4);
            index.skip_hash = true;
        }
        if let Some(version) = config.int("index.version")? {
            index.index_version = u32::try_from(version).ok();
        }
        set("index.skiphash", &mut index.skip_hash)?;
        index.threads = config.parsed("index.threads", |value| {
            match parse::maybe_bool_text(value) {
                Some(several) => Ok(u32::from(!several)),
                None => parse_int(value.unwrap_or_default())
                    .and_then(|n| u32::try_from(n).map_err(|_| "must not be negative")),
            }
        })?;
        index.record_end_of_index_entries = config.bool("index.recordendofindexentries")?;
        index.record_offset_table = config.bool("index.recordoffsettable")?;
        let fsync = config.string("core.fsync")?;
        index.fsync = fsync.is_some_and(fsync_includes_index);
        Ok(index)
    }
}

/// `parse_fsync_components`: whether the list names the index, which it does
/// not by default. As in git, names can be cut short.
fn fsync_includes_index(list: &[u8]) -> bool {
    let names = list.split(|&byte| byte == b',');
    let names = names.map(<[u8]>::trim_ascii_start);
    names.filter(|name| !name.is_empty()).any(|name| {
        let mut with_index = [&b"index"[..], b"added", b"all"].into_iter();
        with_index.any(|full| full.starts_with(name))
    })
}

impl FileRefOptions {
    /// The settings for refs and reflogs.
    ///
    /// * `config`: the repository's configuration.
    /// * `bare`: whether the repository has no work tree. By default it then
    ///   has no reflogs.
    pub fn from_config(config: &Config, bare: bool) -> Result<Self, ConfigError> {
        let default = Self::default();
        let log_refs = config.parsed("core.logallrefupdates", |value| {
            if value.is_some_and(|value| value.eq_ignore_ascii_case(b"always")) {
                return Ok(LogRefs::Always);
            }
            match parse::maybe_bool(value) {
                Some(true) => Ok(LogRefs::Normal),
                Some(false) => Ok(LogRefs::None),
                None => Err("must be a boolean or always"),
            }
        })?;
        let default_log = if bare { LogRefs::None } else { LogRefs::Normal };
        let retry = |key| {
            let timeout = config.int(key)?;
            Ok(timeout.map(|ms| match u64::try_from(ms) {
                Ok(0) => Retry::Once,
                Ok(ms) => Retry::For(Duration::from_millis(ms)),
                Err(_) => Retry::Forever,
            }))
        };
        Ok(Self {
            log_refs: log_refs.unwrap_or(default_log),
            shared: SharedRepository::from_config(config)?,
            ref_lock_retry: retry("core.filesreflocktimeout")?.unwrap_or(default.ref_lock_retry),
            packed_lock_retry: retry("core.packedrefstimeout")?
                .unwrap_or(default.packed_lock_retry),
        })
    }
}

impl SharedRepository {
    /// `git_config_perm`: the value of `core.sharedRepository`.
    ///
    /// * `config`: the repository's configuration.
    pub fn from_config(config: &Config) -> Result<Self, ConfigError> {
        let shared = config.parsed("core.sharedrepository", |value| {
            let group = |on| if on { Self::Group } else { Self::Umask };
            let Some(value) = value else {
                return Ok(Self::Group);
            };
            match value {
                b"umask" | b"" => return Ok(Self::Umask),
                b"group" => return Ok(Self::Group),
                b"all" | b"world" | b"everybody" => return Ok(Self::Everybody),
                _ => {}
            }
            let mode = str::from_utf8(value).ok();
            let Some(mode) = mode.and_then(|text| u32::from_str_radix(text, 8).ok()) else {
                return parse::maybe_bool(Some(value))
                    .map(group)
                    .ok_or("must be umask, group, all, a boolean or a file mode");
            };
            match mode {
                0 => Ok(Self::Umask),
                1 => Ok(Self::Group),
                2 => Ok(Self::Everybody),
                _ if mode & 0o600 != 0o600 => Err("the owner must be able to read and write"),
                _ => Ok(Self::Exact(mode & 0o666)),
            }
        })?;
        Ok(shared.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(entries: &[(&str, &str)]) -> Config {
        let entries = entries.iter().map(|(k, v)| (k.as_bytes(), v.as_bytes()));
        Config::new(entries.map(|(k, v)| (k.into(), Some(v.into()))).collect())
    }

    #[test]
    fn index_settings() {
        let read = |entries: &[_]| IndexConfig::from_config(&config(entries));
        assert_eq!(read(&[]), Ok(IndexConfig::default()));
        let index = read(&[
            ("core.filemode", "true"),
            ("core.filemode", "no"),
            ("core.checkstat", "Minimal"),
            ("feature.manyfiles", "1"),
            ("index.skiphash", "false"),
            ("index.threads", "true"),
            ("core.fsync", "-all, inde"),
        ])
        .unwrap();
        assert!(!index.trust_executable_bit && !index.stat.check_stat && !index.skip_hash);
        assert_eq!((index.index_version, index.threads), (Some(4), Some(0)));
        assert!(index.fsync);
        for (value, expected) in [("none", false), ("committed", false), ("-index", false)] {
            let index = read(&[("core.fsync", value)]).unwrap();
            assert_eq!(index.fsync, expected, "{value}");
        }
        let error = read(&[("core.symlinks", "maybe")]).unwrap_err();
        assert_eq!(error.key, b"core.symlinks");
        assert!(read(&[("index.maxpathlen", "-1")]).is_err());
    }

    #[test]
    fn ref_settings() {
        let read = |entries: &[_], bare| FileRefOptions::from_config(&config(entries), bare);
        assert_eq!(read(&[], false), Ok(FileRefOptions::default()));
        assert_eq!(read(&[], true).unwrap().log_refs, LogRefs::None);
        let options = read(
            &[
                ("core.logallrefupdates", "Always"),
                ("core.filesreflocktimeout", "-1"),
                ("core.packedrefstimeout", "0"),
            ],
            true,
        );
        let options = options.unwrap();
        assert_eq!(options.log_refs, LogRefs::Always);
        assert_eq!(options.ref_lock_retry, Retry::Forever);
        assert_eq!(options.packed_lock_retry, Retry::Once);
        let shared =
            |value| SharedRepository::from_config(&config(&[("core.sharedrepository", value)]));
        assert_eq!(shared("0640"), Ok(SharedRepository::Exact(0o640)));
        assert_eq!(shared("2"), Ok(SharedRepository::Everybody));
        assert_eq!(shared("true"), Ok(SharedRepository::Group));
        assert!(shared("0400").is_err() && shared("some").is_err());
    }
}
