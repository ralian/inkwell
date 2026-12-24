//! How the contents of a file change when it is stored or written, from
//! `convert.c`.
//!
//! Files go through their filter, and line endings are converted, as git does.
//! Files that need `ident` or another encoding, or a filter that is not
//! configured, are refused. See `plan/convert.md`.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;

pub use crate::filter::FilterDriver;

use crate::attr::{AttrState, Attributes};
use crate::config::{Config, ConfigEnv, ConfigError, split_key};
use crate::filter::{FilterRunner, Filtered, Source, Task};
use crate::odb::ObjectStore;
use crate::parse;
use crate::read_cache::IndexState;

/// `enum auto_crlf`: `core.autocrlf`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutoCrlf {
    /// `false`: only files with attributes are converted.
    #[default]
    False,
    /// `true`: text files have LF in the repository and CRLF in the work
    /// tree.
    True,
    /// `input`: text files get LF when they are stored.
    Input,
}

/// `enum eol`: a line ending.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Eol {
    /// A line feed.
    Lf,
    /// A carriage return and a line feed.
    Crlf,
}

impl Eol {
    /// `EOL_NATIVE`.
    const NATIVE: Self = if cfg!(windows) { Self::Crlf } else { Self::Lf };
}

/// `core.safecrlf`: what to do if a file would get other line endings when it
/// is checked out again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SafeCrlf {
    /// `false`: nothing.
    Ignore,
    /// `warn`: report it, see [`HashedFile`](crate::read_cache::HashedFile).
    #[default]
    Warn,
    /// `true`: refuse to store the file.
    Fail,
}

/// The settings outside the work tree that say how files are converted. The
/// default is git's, without any attributes files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversion {
    /// `core.autocrlf`.
    pub auto_crlf: AutoCrlf,
    /// `core.eol`: the line ending of text files in the work tree, or `None`
    /// for that of the platform.
    pub eol: Option<Eol>,
    /// `core.safecrlf`.
    pub safe_crlf: SafeCrlf,
    /// The attributes files of the system and the user. They may not exist.
    /// Relative paths start at the top of the work tree.
    pub attributes_files: Vec<PathBuf>,
    /// `attr.tree`: a tree that the attributes come from. This is not
    /// supported.
    pub attributes_tree: Option<Vec<u8>>,
    /// `filter.<name>`, by name. **These are programs that storing and
    /// writing a file runs.** A file whose filter is not here is not stored,
    /// and is written as it is.
    pub filters: HashMap<Vec<u8>, FilterDriver>,
}

/// How storing a file and checking it out again changes its line endings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EolChange {
    /// CRLF is replaced by LF.
    ToLf,
    /// LF is replaced by CRLF.
    ToCrlf,
}

/// `enum convert_crlf_action`: how the line endings of a file are converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrlfAction {
    /// `CRLF_BINARY`: they are not.
    Keep,
    /// `CRLF_TEXT_INPUT` and `CRLF_TEXT_CRLF`: it is a text file.
    Text(Eol),
    /// `CRLF_AUTO_INPUT` and `CRLF_AUTO_CRLF`, and `CRLF_AUTO` with the
    /// default ending: it is converted if it looks like a text file.
    Auto(Eol),
}

/// The flags of `convert_to_git` that matter here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Compare the contents, or see what would be stored.
    Hash,
    /// `CONV_WRITE_OBJECT`: store the contents.
    Store,
    /// `CONV_EOL_RENORMALIZE`: convert even if the indexed blob has CRLF.
    Renormalize,
}

/// `struct conv_attrs`: how a blob is converted when it is written to the work
/// tree.
#[derive(Clone, Debug)]
pub(crate) struct ToWorktree {
    action: CrlfAction,
    /// The name of the filter.
    filter: Option<Vec<u8>>,
}

/// What `crlf_to_git` makes of a file.
pub(crate) struct Converted {
    pub data: Vec<u8>,
    pub eol_change: Option<EolChange>,
}

impl Conversion {
    /// Take the settings from a configuration.
    ///
    /// * `config`: the repository's configuration.
    /// * `env`: where the attributes files of the system and the user are.
    #[maybe_async::maybe_async]
    pub async fn from_config(config: &Config, env: &ConfigEnv) -> Result<Self, ConfigError> {
        let user = config.path("core.attributesfile", env).await?;
        let user = user.or_else(|| env.global_attributes.clone());
        let eol = config
            .value("core.eol")
            .flatten()
            .map(<[u8]>::to_ascii_lowercase);
        Ok(Self {
            auto_crlf: setting(
                config,
                "core.autocrlf",
                ("input", AutoCrlf::Input),
                [AutoCrlf::False, AutoCrlf::True],
            )?,
            eol: match eol.as_deref() {
                Some(b"lf") => Some(Eol::Lf),
                Some(b"crlf") => Some(Eol::Crlf),
                _ => None,
            },
            safe_crlf: setting(
                config,
                "core.safecrlf",
                ("warn", SafeCrlf::Warn),
                [SafeCrlf::Ignore, SafeCrlf::Fail],
            )?,
            attributes_files: env.system_attributes.iter().cloned().chain(user).collect(),
            attributes_tree: config.string("attr.tree")?.map(<[u8]>::to_vec),
            filters: read_filters(config)?,
        })
    }

    /// `text_eol_is_crlf`: the line ending of text files in the work tree.
    fn text_eol(&self) -> Eol {
        match self.auto_crlf {
            AutoCrlf::True => Eol::Crlf,
            AutoCrlf::Input => Eol::Lf,
            AutoCrlf::False => self.eol.unwrap_or(Eol::NATIVE),
        }
    }

    /// The part of `convert_attrs` about line endings.
    fn crlf_action(&self, attributes: &Attributes) -> CrlfAction {
        let action = |name| match attributes.get(name) {
            AttrState::Set => Some(CrlfAction::Text(self.text_eol())),
            AttrState::Unset => Some(CrlfAction::Keep),
            AttrState::Value(value) if value == b"input" => Some(CrlfAction::Text(Eol::Lf)),
            AttrState::Value(value) if value == b"auto" => Some(CrlfAction::Auto(self.text_eol())),
            _ => None,
        };
        let action = action("text").or_else(|| action("crlf"));
        let eol = match attributes.get("eol") {
            AttrState::Value(value) if value == b"lf" => Some(Eol::Lf),
            AttrState::Value(value) if value == b"crlf" => Some(Eol::Crlf),
            _ => None,
        };
        match (action, eol) {
            (Some(CrlfAction::Keep), _) => CrlfAction::Keep,
            (Some(CrlfAction::Auto(_)), Some(eol)) => CrlfAction::Auto(eol),
            (_, Some(eol)) => CrlfAction::Text(eol),
            (Some(action), None) => action,
            (None, None) => match self.auto_crlf {
                AutoCrlf::False => CrlfAction::Keep,
                AutoCrlf::True => CrlfAction::Auto(Eol::Crlf),
                AutoCrlf::Input => CrlfAction::Auto(Eol::Lf),
            },
        }
    }

    /// The first part of `convert_to_git`: run the file's filter. Returns the
    /// filtered contents, or the old ones with the reason, if the filter
    /// failed but is optional.
    ///
    /// * `path`: the path of the file.
    /// * `data`: its contents.
    /// * `attributes`: its attributes.
    /// * `runner`: runs the filter.
    ///
    /// Fails if the filter is not configured or does not start, or is
    /// required and fails, and with [`io::ErrorKind::Unsupported`] if the file needs a conversion that
    /// is not ported.
    #[maybe_async::maybe_async]
    pub(crate) async fn clean(
        &self,
        path: &[u8],
        data: Vec<u8>,
        attributes: &Attributes,
        runner: &FilterRunner,
    ) -> io::Result<(Vec<u8>, Option<String>)> {
        check_ported(path, attributes)?;
        let AttrState::Value(name) = attributes.get("filter") else {
            return Ok((data, None));
        };
        let shown = String::from_utf8_lossy;
        let driver = self.filters.get(name);
        let driver = driver.filter(|driver| driver.is_configured());
        // Git stores the file as it is, which commits what the filter should
        // have kept out.
        let driver = driver.ok_or_else(|| {
            let (path, name) = (shown(path), shown(name));
            let message = format!("'{path}' needs the filter '{name}', which is not configured");
            io::Error::new(io::ErrorKind::InvalidInput, message)
        })?;
        run_filter(runner, driver, name, Task::Clean, path, data).await
    }

    /// `convert_attrs` for a blob that is to be written.
    ///
    /// * `path`: the path of the file.
    /// * `attributes`: its attributes.
    ///
    /// Fails with [`io::ErrorKind::Unsupported`] if the file needs a conversion
    /// that is not ported.
    pub(crate) fn to_worktree(
        &self,
        path: &[u8],
        attributes: &Attributes,
    ) -> io::Result<ToWorktree> {
        check_ported(path, attributes)?;
        let filter = match attributes.get("filter") {
            AttrState::Value(name) => Some(name.clone()),
            _ => None,
        };
        Ok(ToWorktree {
            action: self.crlf_action(attributes),
            filter,
        })
    }

    /// `convert_to_working_tree_ca`: what is written for a blob. Returns the
    /// contents, and the reason if the filter failed but is optional.
    ///
    /// * `path`: the path of the file.
    /// * `data`: the blob.
    /// * `how`: from [`Self::to_worktree`].
    /// * `source`: where the blob is from, for the filter.
    /// * `runner`: runs the filter.
    ///
    /// Fails if the filter does not start, or is required and fails.
    #[maybe_async::maybe_async]
    pub(crate) async fn smudge(
        &self,
        path: &[u8],
        data: Vec<u8>,
        how: &ToWorktree,
        source: Source,
        runner: &FilterRunner,
    ) -> io::Result<(Vec<u8>, Option<String>)> {
        let data = crlf_to_worktree(data, how.action);
        let filter = how.filter.as_ref();
        match filter.and_then(|name| Some((name, self.filters.get(name)?))) {
            Some((name, driver)) => {
                run_filter(runner, driver, name, Task::Smudge(source), path, data).await
            }
            None => Ok((data, None)),
        }
    }

    /// `crlf_to_git`: the contents that are stored for a file.
    ///
    /// * `path`: the path of the file.
    /// * `data`: its contents, after [`Self::clean`].
    /// * `attributes`: its attributes.
    /// * `purpose`: what the result is for.
    /// * `store`: the object store.
    /// * `index`: the index, whose blob at `path` can matter.
    ///
    /// Fails if `core.safecrlf` does not allow the change.
    #[maybe_async::maybe_async]
    pub(crate) async fn crlf_to_git(
        &self,
        path: &[u8],
        data: Vec<u8>,
        attributes: &Attributes,
        purpose: Purpose,
        store: &impl ObjectStore,
        index: &IndexState,
    ) -> io::Result<Converted> {
        let action = self.crlf_action(attributes);
        let mut converted = Converted {
            data,
            eol_change: None,
        };
        let eol = match action {
            CrlfAction::Keep => return Ok(converted),
            CrlfAction::Text(eol) | CrlfAction::Auto(eol) => eol,
        };
        let stats = TextStats::gather(&converted.data);
        let is_auto = matches!(action, CrlfAction::Auto(_));
        if is_auto && stats.is_binary() {
            return Ok(converted);
        }
        let mut to_lf = stats.crlf > 0;
        if to_lf && is_auto && purpose != Purpose::Renormalize {
            // Git leaves CRLF alone if it is already in the repository.
            let old = index.read_blob(store, path).await?.unwrap_or_default();
            let old = TextStats::gather(&old);
            to_lf = old.crlf == 0 || old.is_binary();
        }

        if purpose == Purpose::Store && self.safe_crlf != SafeCrlf::Ignore {
            converted.eol_change = stats.round_trip(to_lf, eol, is_auto);
            if let Some(change) = converted.eol_change
                && self.safe_crlf == SafeCrlf::Fail
            {
                let (old, new) = change.names();
                let path = String::from_utf8_lossy(path);
                let message = format!("{old} would be replaced by {new} in {path}");
                return Err(io::Error::new(io::ErrorKind::InvalidData, message));
            }
        }
        if to_lf {
            let data = &converted.data;
            let next = data.iter().skip(1).map(Some).chain([None]);
            let bytes = data.iter().zip(next);
            let bytes = bytes.filter(|&(&byte, next)| byte != b'\r' || next != Some(&b'\n'));
            converted.data = bytes.map(|(&byte, _)| byte).collect();
        }
        Ok(converted)
    }
}

/// Run a filter. Returns the new contents, or the old ones with the reason, if
/// the filter failed but is optional.
#[maybe_async::maybe_async]
async fn run_filter(
    runner: &FilterRunner,
    driver: &FilterDriver,
    name: &[u8],
    task: Task,
    path: &[u8],
    data: Vec<u8>,
) -> io::Result<(Vec<u8>, Option<String>)> {
    let kind = match task {
        Task::Clean => "clean",
        Task::Smudge(_) => "smudge",
    };
    match runner.apply(task, driver, path, data).await? {
        Filtered::Done(data) => Ok((data, None)),
        Filtered::Unchanged(_, reason) if driver.required => {
            let shown = String::from_utf8_lossy;
            let (path, name) = (shown(path), shown(name));
            let reason = reason.map(|reason| format!(": {reason}"));
            let reason = reason.unwrap_or_default();
            let message = format!("{path}: {kind} filter '{name}' failed{reason}");
            Err(io::Error::other(message))
        }
        Filtered::Unchanged(data, reason) => Ok((data, reason)),
    }
}

/// `crlf_to_worktree`
fn crlf_to_worktree(data: Vec<u8>, action: CrlfAction) -> Vec<u8> {
    let is_auto = match action {
        CrlfAction::Text(Eol::Crlf) => false,
        CrlfAction::Auto(Eol::Crlf) => true,
        _ => return data,
    };
    let stats = TextStats::gather(&data);
    if stats.lone_lf == 0 || is_auto && (stats.crlf > 0 || stats.is_binary()) {
        return data;
    }
    let mut converted = Vec::with_capacity(data.len() + stats.lone_lf);
    for &byte in &data {
        if byte == b'\n' && converted.last() != Some(&b'\r') {
            converted.push(b'\r');
        }
        converted.push(byte);
    }
    converted
}

impl EolChange {
    /// The old and the new line ending, as git names them.
    pub fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::ToLf => ("CRLF", "LF"),
            Self::ToCrlf => ("LF", "CRLF"),
        }
    }
}

/// `struct text_stat`: what is in a file.
#[derive(Clone, Copy, Debug, Default)]
struct TextStats {
    nul: usize,
    lone_cr: usize,
    lone_lf: usize,
    crlf: usize,
    printable: usize,
    nonprintable: usize,
}

impl TextStats {
    /// `gather_stats`.
    fn gather(data: &[u8]) -> Self {
        let mut stats = Self::default();
        let mut last = None;
        for &byte in data {
            match byte {
                b'\n' if last == Some(b'\r') => {
                    stats.lone_cr -= 1;
                    stats.crlf += 1;
                }
                b'\n' => stats.lone_lf += 1,
                b'\r' => stats.lone_cr += 1,
                0 => {
                    stats.nul += 1;
                    stats.nonprintable += 1;
                }
                b'\x08' | b'\t' | b'\x1b' | b'\x0c' => stats.printable += 1,
                127 | ..32 => stats.nonprintable += 1,
                _ => stats.printable += 1,
            }
            last = Some(byte);
        }
        // `^Z`, the end of a file in DOS.
        if last == Some(b'\x1a') {
            stats.nonprintable -= 1;
        }
        stats
    }

    /// `convert_is_binary`.
    fn is_binary(&self) -> bool {
        self.lone_cr > 0 || self.nul > 0 || self.printable >> 7 < self.nonprintable
    }

    /// `will_convert_lf_to_crlf` and `check_global_conv_flags_eol`: how the
    /// line endings change if the file is stored and checked out again.
    ///
    /// * `to_lf`: whether CRLF becomes LF when it is stored.
    /// * `eol`: the line ending in the work tree.
    /// * `is_auto`: whether files that do not look like text are left alone.
    fn round_trip(&self, to_lf: bool, eol: Eol, is_auto: bool) -> Option<EolChange> {
        let mut new = *self;
        if to_lf {
            new.lone_lf += std::mem::take(&mut new.crlf);
        }
        let is_kept = is_auto && (new.lone_cr > 0 || new.crlf > 0 || new.is_binary());
        if eol == Eol::Crlf && !is_kept {
            new.crlf += std::mem::take(&mut new.lone_lf);
        }
        if self.crlf > 0 && new.crlf == 0 {
            Some(EolChange::ToLf)
        } else if self.lone_lf > 0 && new.lone_lf == 0 {
            Some(EolChange::ToCrlf)
        } else {
            None
        }
    }
}

/// Fail if a file needs a conversion that is not ported.
fn check_ported(path: &[u8], attributes: &Attributes) -> io::Result<()> {
    let path = String::from_utf8_lossy(path);
    let text = String::from_utf8_lossy;
    if *attributes.get("ident") == AttrState::Set {
        return Err(unsupported(format!(
            "'{path}' has the attribute 'ident', which is not supported"
        )));
    }
    match attributes.get("working-tree-encoding") {
        AttrState::Unspecified => Ok(()),
        AttrState::Set | AttrState::Unset => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "true/false are no valid working-tree-encodings",
        )),
        AttrState::Value(encoding) if encoding.is_empty() || is_utf8(encoding) => Ok(()),
        AttrState::Value(encoding) => {
            let encoding = text(encoding);
            Err(unsupported(format!(
                "'{path}' has the encoding '{encoding}', and encodings are not supported"
            )))
        }
    }
}

/// `is_encoding_utf8`.
fn is_utf8(encoding: &[u8]) -> bool {
    encoding.eq_ignore_ascii_case(b"UTF-8") || encoding.eq_ignore_ascii_case(b"UTF8")
}

/// `read_convert_config`
fn read_filters(config: &Config) -> Result<HashMap<Vec<u8>, FilterDriver>, ConfigError> {
    let mut filters: HashMap<_, FilterDriver> = HashMap::new();
    for (key, value) in config.entries() {
        let Some((section, Some(name), variable)) = split_key(key) else {
            continue;
        };
        if section != b"filter" {
            continue;
        }
        let error = |reason| ConfigError {
            key: key.clone(),
            reason,
        };
        let driver = filters.entry(name.to_vec()).or_default();
        let value = value.as_deref();
        let command = || value.map(<[u8]>::to_vec).ok_or("the value is missing");
        match &variable[..] {
            b"clean" => driver.clean = Some(command().map_err(error)?),
            b"smudge" => driver.smudge = Some(command().map_err(error)?),
            b"process" => driver.process = Some(command().map_err(error)?),
            b"required" => {
                let required = parse::maybe_bool(value).ok_or("must be a boolean");
                driver.required = required.map_err(error)?;
            }
            _ => {}
        }
    }
    Ok(filters)
}

/// A setting that is a boolean or a word.
///
/// * `word`: the word and what it means.
/// * `meanings`: what `false` and `true` mean.
fn setting<T: Copy + Default>(
    config: &Config,
    key: &str,
    word: (&str, T),
    meanings: [T; 2],
) -> Result<T, ConfigError> {
    let Some(value) = config.value(key) else {
        return Ok(T::default());
    };
    if value.is_some_and(|value| value.eq_ignore_ascii_case(word.0.as_bytes())) {
        return Ok(word.1);
    }
    let value = parse::maybe_bool(value).ok_or_else(|| ConfigError {
        key: key.into(),
        reason: "must be a boolean or one of its special values",
    })?;
    Ok(meanings[usize::from(value)])
}

/// An error for something that is not ported.
pub(crate) fn unsupported(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, reason.into())
}
