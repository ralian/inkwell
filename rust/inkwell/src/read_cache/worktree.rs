//! Comparing index entries with files, refreshing them and adding files:
//! `ie_match_stat`, `refresh_index`, `add_to_index` and the functions
//! around them.

use std::io;
use std::path::{Path, PathBuf};

use super::{
    AddEntryError, AddOptions, CE_ADDED, CE_ENTRY_CHANGED, CE_INTENT_TO_ADD, CE_REMOVE,
    CE_SKIP_WORKTREE, CE_UPTODATE, CE_VALID, CacheEntry, HashedFile, IndexFileOptions,
    IndexRepository, IndexState, create_ce_mode,
};
use crate::config::path_from_bytes;
use crate::convert::EolChange;
use crate::hash::{HashAlgo, ObjectId};
use crate::odb::{ObjectType, hash_object};
use crate::statinfo::{
    DATA_CHANGED, MODE_CHANGED, MTIME_CHANGED, S_IFDIR, S_IFGITLINK, S_IFLNK, S_IFMT, S_IFREG,
    Stat, StatData, StatPolicy, TYPE_CHANGED,
};
use crate::tempfile::fs;

/// The `CE_MATCH_*` options of [`IndexState::match_stat`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchOptions {
    /// `CE_MATCH_IGNORE_VALID`: compare even [`CE_VALID`] entries.
    pub ignore_valid: bool,
    /// `CE_MATCH_IGNORE_SKIP_WORKTREE`: compare even [`CE_SKIP_WORKTREE`]
    /// entries.
    pub ignore_skip_worktree: bool,
    /// `CE_MATCH_RACY_IS_DIRTY`: report a racily clean entry as changed
    /// instead of comparing its contents.
    pub racy_is_dirty: bool,
    /// `CE_MATCH_IGNORE_MISSING`: a missing file is not a change. Only for
    /// refreshing.
    pub ignore_missing: bool,
}

/// The `REFRESH_*` options of [`IndexState::refresh`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefreshOptions {
    /// `REFRESH_REALLY`: check [`CE_VALID`] entries too.
    pub really: bool,
    /// `REFRESH_UNMERGED`: do not report unmerged paths.
    pub allow_unmerged: bool,
    /// `REFRESH_QUIET`: report only unmerged paths.
    pub quiet: bool,
    /// `REFRESH_IGNORE_MISSING`: do not report missing files.
    pub ignore_missing: bool,
    /// `REFRESH_IGNORE_SUBMODULES`: skip submodules.
    pub ignore_submodules: bool,
    /// `REFRESH_IGNORE_SKIP_WORKTREE`: skip [`CE_SKIP_WORKTREE`] entries
    /// without marking them up to date.
    pub ignore_skip_worktree: bool,
}

/// How a path differs from the work tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssueKind {
    /// The contents or the mode differ.
    Modified,
    /// The file is missing.
    Deleted,
    /// The file has another type.
    TypeChanged,
    /// The entry is only intended to be added.
    Added,
    /// The path is unmerged.
    Unmerged,
}

/// A path that [`IndexState::refresh`] could not mark as up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshIssue {
    /// The entry name.
    pub path: Vec<u8>,
    /// What is wrong with it.
    pub kind: IssueKind,
}

impl RefreshIssue {
    /// The line `refresh_index` prints, without the newline.
    ///
    /// * `porcelain`: `REFRESH_IN_PORCELAIN`; `M<TAB>path` instead of
    ///   `path: needs update`.
    pub fn message(&self, porcelain: bool) -> Vec<u8> {
        let (letter, needs) = match self.kind {
            IssueKind::Modified => ("M\t", ": needs update"),
            IssueKind::Deleted => ("D\t", ": needs update"),
            IssueKind::TypeChanged => ("T\t", ": needs update"),
            IssueKind::Added => ("A\t", ": needs update"),
            IssueKind::Unmerged => ("U\t", ": needs merge"),
        };
        if porcelain {
            [letter.as_bytes(), &self.path].concat()
        } else {
            [&self.path, needs.as_bytes()].concat()
        }
    }
}

/// The `ADD_CACHE_*` options of [`IndexState::add_file`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddFileOptions {
    /// `ADD_CACHE_PRETEND`: change and store nothing.
    pub pretend: bool,
    /// `ADD_CACHE_INTENT`: record only the intent to add, as `git add -N`.
    pub intent_to_add: bool,
    /// `ADD_CACHE_RENORMALIZE`: hash the file again even if it is
    /// unchanged, converting line endings.
    pub renormalize: bool,
}

/// What [`IndexState::add_file`] did, for `ADD_CACHE_VERBOSE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddOutcome {
    /// The entry is new or differs from before; git prints `add '<path>'`.
    Added,
    /// The index already had this content and mode.
    Unchanged,
}

/// The result of [`IndexState::add_file`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedFile {
    /// Whether the entry changed.
    pub outcome: AddOutcome,
    /// See [`HashedFile::eol_change`].
    pub eol_change: Option<EolChange>,
    /// See [`HashedFile::filter_error`].
    pub filter_error: Option<String>,
}

/// What `refresh_cache_ent` found.
enum Refreshed {
    /// Leave the entry as it is.
    Keep,
    /// Mark the entry [`CE_UPTODATE`].
    UpToDate,
    /// The contents match: use this entry, with new stat data.
    Updated(Box<CacheEntry>),
    /// `ENOENT`.
    Missing,
    /// `EINVAL`: the file differs in these ways.
    Modified(u32),
    /// `lstat` failed.
    Unreadable,
}

/// `has_symlink_leading_path` from `symlinks.c`, remembering the last
/// directory found to be real.
#[derive(Default)]
pub(crate) struct LeadingDirs {
    real: Vec<u8>,
}

#[maybe_async::maybe_async]
impl LeadingDirs {
    /// Whether a leading directory of `name` is a symbolic link, so that
    /// the file is not really in the work tree.
    pub(crate) async fn has_symlink(&mut self, root: &Path, name: &[u8]) -> bool {
        let Some(dir_len) = name.iter().rposition(|&c| c == b'/') else {
            return false;
        };
        let known = self
            .real
            .iter()
            .zip(name)
            .take_while(|(a, b)| a == b)
            .count();
        let known_len = if known == self.real.len() { known } else { 0 };
        let ends = (1..=dir_len).filter(|&i| name[i] == b'/' && i >= known_len);
        for end in ends {
            match fs::symlink_metadata(&worktree_path(root, &name[..end])).await {
                Ok(metadata) if metadata.is_symlink() => return true,
                Ok(metadata) if metadata.is_dir() => {
                    self.real = name[..=end].to_vec();
                }
                _ => return false,
            }
        }
        false
    }
}

/// The path of an entry in the file system.
pub(crate) fn worktree_path(root: &Path, name: &[u8]) -> PathBuf {
    root.join(path_from_bytes(name))
}

/// `strbuf_readlink`: the target of a symbolic link as git stores it.
#[maybe_async::maybe_async]
async fn read_link(path: &Path) -> io::Result<Vec<u8>> {
    let target = fs::read_link(path).await?;
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStringExt::into_vec(target.into_os_string());
    #[cfg(not(unix))]
    let bytes = target.to_string_lossy().replace('\\', "/").into_bytes();
    Ok(bytes)
}

fn empty_blob(algo: HashAlgo) -> ObjectId {
    hash_object(algo, ObjectType::Blob, b"")
}

/// `ce_modified_check_fs`: compare the contents of a file with an entry.
/// Returns [`DATA_CHANGED`], [`TYPE_CHANGED`] or 0. A file that cannot be
/// read counts as changed.
#[maybe_async::maybe_async]
async fn check_contents(
    repo: &impl IndexRepository,
    index: &IndexState,
    entry: &CacheEntry,
    stat: &Stat,
) -> u32 {
    let same = match stat.mode & S_IFMT {
        S_IFREG => {
            let hashed = repo
                .hash_file(index, &entry.name, stat, IndexFileOptions::default())
                .await;
            hashed.is_ok_and(|hashed| hashed.oid == entry.oid)
        }
        S_IFLNK => link_matches(repo, entry).await.unwrap_or(false),
        S_IFDIR if entry.is_gitlink() => gitlink_matches(repo, entry).await,
        _ => return TYPE_CHANGED,
    };
    if same { 0 } else { DATA_CHANGED }
}

/// `ce_compare_link`.
#[maybe_async::maybe_async]
async fn link_matches(repo: &impl IndexRepository, entry: &CacheEntry) -> io::Result<bool> {
    let target = read_link(&worktree_path(repo.worktree(), &entry.name)).await?;
    let object = repo.read_object(&entry.oid).await?;
    Ok(object.is_some_and(|(_, data)| data == target))
}

/// `ce_compare_gitlink`: a submodule without a repository or a commit
/// matches. One that `repo` does not support does not, so that it is not
/// taken for unchanged.
#[maybe_async::maybe_async]
async fn gitlink_matches(repo: &impl IndexRepository, entry: &CacheEntry) -> bool {
    match repo.resolve_gitlink(&entry.name).await {
        Ok(Some(head)) => head == entry.oid,
        Ok(None) => true,
        Err(e) => e.kind() != io::ErrorKind::Unsupported,
    }
}

/// `ce_match_stat_basic`: compare type, mode and stat data.
#[maybe_async::maybe_async]
async fn match_stat_basic(repo: &impl IndexRepository, entry: &CacheEntry, stat: &Stat) -> u32 {
    if entry.has(CE_REMOVE) {
        return MODE_CHANGED | DATA_CHANGED | TYPE_CHANGED;
    }
    let config = repo.index_config();
    let kind = stat.mode & S_IFMT;
    let mut changed = match entry.mode & S_IFMT {
        S_IFREG => {
            let mode_differs = config.trust_executable_bit && (entry.mode ^ stat.mode) & 0o100 != 0;
            let mode = if mode_differs { MODE_CHANGED } else { 0 };
            mode | if kind == S_IFREG { 0 } else { TYPE_CHANGED }
        }
        S_IFLNK if kind == S_IFLNK || kind == S_IFREG && !config.has_symlinks => 0,
        S_IFGITLINK if kind == S_IFDIR => {
            return if gitlink_matches(repo, entry).await {
                0
            } else {
                DATA_CHANGED
            };
        }
        S_IFGITLINK => return TYPE_CHANGED,
        _ => TYPE_CHANGED,
    };
    changed |= entry.stat.changes(stat, &config.stat);
    // Racily smudged entry?
    if entry.stat.size == 0 && entry.oid != empty_blob(repo.hash_algo()) {
        changed |= DATA_CHANGED;
    }
    changed
}

impl IndexState {
    /// `is_racy_stat`: whether a file with `data` may have changed after it
    /// was recorded without its time stamp showing it, because it is not
    /// older than the index file.
    fn is_racy_stat(&self, data: &StatData, policy: &StatPolicy) -> bool {
        self.timestamp.sec != 0
            && if policy.use_nanosec {
                self.timestamp <= data.mtime
            } else {
                self.timestamp.sec <= data.mtime.sec
            }
    }

    /// `is_racy_timestamp`: whether `entry` is racily clean, so that equal
    /// stat data does not prove that the file is unchanged.
    ///
    /// * `entry`: an entry of this index.
    /// * `policy`: the repository's settings.
    pub fn is_racy_timestamp(&self, entry: &CacheEntry, policy: &StatPolicy) -> bool {
        !entry.is_gitlink() && self.is_racy_stat(&entry.stat, policy)
    }

    /// `has_racy_timestamp`: whether any entry is racily clean.
    ///
    /// * `policy`: the repository's settings.
    pub fn has_racy_timestamp(&self, policy: &StatPolicy) -> bool {
        self.entries
            .iter()
            .any(|ce| self.is_racy_timestamp(ce, policy))
    }

    /// `match_stat_data_racy`: like [`StatData::changes`], but a racily
    /// clean file counts as [`MTIME_CHANGED`].
    ///
    /// * `data`: the recorded stat data of a file outside the index.
    /// * `stat`: the file now.
    /// * `policy`: the repository's settings.
    pub fn match_stat_data_racy(&self, data: &StatData, stat: &Stat, policy: &StatPolicy) -> u32 {
        if self.is_racy_stat(data, policy) {
            return MTIME_CHANGED;
        }
        data.changes(stat, policy)
    }
}

/// `fill_stat_cache_info`: record that `entry` matches the file `stat`.
fn fill_stat(entry: &mut CacheEntry, stat: &Stat, assume_unchanged: bool) {
    entry.stat = stat.data;
    if assume_unchanged {
        entry.flags |= CE_VALID;
    }
    if stat.mode & S_IFMT == S_IFREG {
        entry.flags |= CE_UPTODATE;
    }
}

impl IndexState {
    /// `update_ce_after_write`: record that the file of an entry was just
    /// written.
    ///
    /// * `pos`: the entry's position.
    /// * `stat`: from `lstat` of the file.
    /// * `assume_unchanged`: `core.ignoreStat`.
    pub(crate) fn mark_written(&mut self, pos: usize, stat: &Stat, assume_unchanged: bool) {
        fill_stat(&mut self.entries[pos], stat, assume_unchanged);
        self.changes |= CE_ENTRY_CHANGED;
    }
}

#[maybe_async::maybe_async]
impl IndexState {
    /// `ie_match_stat`: how a file differs from `entry`, by its stat data,
    /// and by its contents only if the entry is racily clean.
    ///
    /// * `repo`: the repository.
    /// * `entry`: an entry of this index.
    /// * `stat`: from `lstat` of the entry's path.
    /// * `options`: which promises and races to ignore.
    ///
    /// Returns a combination of the `*_CHANGED` flags in
    /// [`crate::statinfo`]. A difference in stat data alone does not mean
    /// that the contents differ; see [`IndexState::modified`].
    pub async fn match_stat(
        &self,
        repo: &impl IndexRepository,
        entry: &CacheEntry,
        stat: &Stat,
        options: &MatchOptions,
    ) -> u32 {
        if !options.ignore_skip_worktree && entry.has(CE_SKIP_WORKTREE)
            || !options.ignore_valid && entry.has(CE_VALID)
        {
            return 0;
        }
        if entry.has(CE_INTENT_TO_ADD) {
            return DATA_CHANGED | TYPE_CHANGED | MODE_CHANGED;
        }
        let changed = match_stat_basic(repo, entry, stat).await;
        if changed != 0 || !self.is_racy_timestamp(entry, &repo.index_config().stat) {
            return changed;
        }
        if options.racy_is_dirty {
            return DATA_CHANGED;
        }
        check_contents(repo, self, entry, stat).await
    }

    /// `ie_modified`: how a file differs from `entry`, reading the file if
    /// its stat data differs.
    ///
    /// * `repo`: the repository.
    /// * `entry`: an entry of this index.
    /// * `stat`: from `lstat` of the entry's path.
    /// * `options`: which promises and races to ignore.
    ///
    /// Returns 0 if the contents are the same.
    pub async fn modified(
        &self,
        repo: &impl IndexRepository,
        entry: &CacheEntry,
        stat: &Stat,
        options: &MatchOptions,
    ) -> u32 {
        let changed = self.match_stat(repo, entry, stat, options).await;
        if changed == 0 || changed & (MODE_CHANGED | TYPE_CHANGED) != 0 {
            return changed;
        }
        // A size of 0 may mean that the file was never looked at, so only a
        // known size proves a difference.
        if changed & DATA_CHANGED != 0 && (entry.is_gitlink() || entry.stat.size != 0) {
            return changed;
        }
        match check_contents(repo, self, entry, stat).await {
            0 => 0,
            contents => changed | contents,
        }
    }

    /// `ce_smudge_racily_clean_entry` for every entry that needs it: set
    /// the size of an entry that looks clean but is not to 0, so that the
    /// next reader compares its contents.
    pub(super) async fn smudge_racy_entries(&mut self, repo: &impl IndexRepository) {
        for i in self.racy_positions(repo.index_config()) {
            let entry = &self.entries[i];
            let path = worktree_path(repo.worktree(), &entry.name);
            let Ok(metadata) = fs::symlink_metadata(&path).await else {
                continue;
            };
            let stat = Stat::from(&metadata);
            if match_stat_basic(repo, entry, &stat).await == 0
                && check_contents(repo, self, entry, &stat).await != 0
            {
                self.entries[i].stat.size = 0;
            }
        }
    }

    /// `refresh_cache_ent`.
    async fn refresh_entry(
        &self,
        repo: &impl IndexRepository,
        entry: &CacheEntry,
        options: &MatchOptions,
        dirs: &mut LeadingDirs,
    ) -> Refreshed {
        if entry.has(CE_UPTODATE) {
            return Refreshed::Keep;
        }
        if !options.ignore_skip_worktree && entry.has(CE_SKIP_WORKTREE)
            || !options.ignore_valid && entry.has(CE_VALID)
        {
            return Refreshed::UpToDate;
        }
        let missing = if options.ignore_missing {
            Refreshed::Keep
        } else {
            Refreshed::Missing
        };
        if dirs.has_symlink(repo.worktree(), &entry.name).await {
            return missing;
        }
        let path = worktree_path(repo.worktree(), &entry.name);
        let stat = match fs::symlink_metadata(&path).await {
            Ok(metadata) => Stat::from(&metadata),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return missing,
            Err(_) => return Refreshed::Unreadable,
        };
        let assume_unchanged = repo.index_config().assume_unchanged;
        let changed = self.match_stat(repo, entry, &stat, options).await;
        let mark_valid_again = options.ignore_valid && assume_unchanged && !entry.has(CE_VALID);
        if changed == 0 && !mark_valid_again {
            return if entry.is_gitlink() {
                Refreshed::Keep
            } else {
                Refreshed::UpToDate
            };
        }
        if self.modified(repo, entry, &stat, options).await != 0 {
            return Refreshed::Modified(changed);
        }
        let mut updated = entry.clone();
        fill_stat(&mut updated, &stat, assume_unchanged);
        if !options.ignore_valid && assume_unchanged && !entry.has(CE_VALID) {
            updated.flags &= !CE_VALID;
        }
        Refreshed::Updated(Box::new(updated))
    }

    /// `refresh_index`: update the stat data of entries whose contents
    /// still match the work tree.
    ///
    /// * `repo`: the repository.
    /// * `options`: what to skip and what to report.
    /// * `matches`: which entries to look at, git's pathspec.
    ///
    /// Returns the paths that differ, in index order. Git prints them
    /// ([`RefreshIssue::message`]) and returns 1 if there are any.
    pub async fn refresh(
        &mut self,
        repo: &impl IndexRepository,
        options: &RefreshOptions,
        matches: impl Fn(&CacheEntry) -> bool,
    ) -> Vec<RefreshIssue> {
        let match_options = MatchOptions {
            ignore_valid: options.really,
            ignore_missing: options.ignore_missing,
            ..MatchOptions::default()
        };
        let mut dirs = LeadingDirs::default();
        let mut issues: Vec<RefreshIssue> = Vec::new();
        for i in 0..self.entries.len() {
            let entry = &self.entries[i];
            let skipped = options.ignore_submodules && entry.is_gitlink()
                || options.ignore_skip_worktree && entry.has(CE_SKIP_WORKTREE)
                || entry.is_sparse_dir()
                || !matches(entry);
            if skipped {
                continue;
            }
            let mut report = |kind| {
                issues.push(RefreshIssue {
                    path: entry.name.clone(),
                    kind,
                });
            };
            if entry.stage() != 0 {
                let first = i == 0 || self.entries[i - 1].name != entry.name;
                if first && !options.allow_unmerged {
                    report(IssueKind::Unmerged);
                }
                continue;
            }
            let refreshed = self
                .refresh_entry(repo, entry, &match_options, &mut dirs)
                .await;
            let kind = match refreshed {
                Refreshed::Keep => continue,
                Refreshed::UpToDate => {
                    self.entries[i].flags |= CE_UPTODATE;
                    continue;
                }
                Refreshed::Updated(updated) => {
                    self.replace_entry(i, *updated);
                    continue;
                }
                Refreshed::Missing => IssueKind::Deleted,
                _ if entry.has(CE_INTENT_TO_ADD) => IssueKind::Added,
                Refreshed::Modified(changed) if changed & TYPE_CHANGED != 0 => {
                    IssueKind::TypeChanged
                }
                Refreshed::Modified(_) | Refreshed::Unreadable => IssueKind::Modified,
            };
            if !options.quiet {
                report(kind);
            }
            if options.really && matches!(refreshed, Refreshed::Modified(_)) {
                self.entries[i].flags &= !CE_VALID;
                self.changes |= CE_ENTRY_CHANGED;
            }
        }
        issues
    }

    /// `rename_index_entry_at`: give an entry another name, keeping its
    /// object, mode and stage.
    ///
    /// * `repo`: the repository. The file should already have its new name.
    /// * `pos`: the entry's position.
    /// * `new_name`: the new entry name. An entry there is replaced.
    ///
    /// # Panics
    ///
    /// If `pos` is not a position in the index.
    pub async fn rename_entry_at(
        &mut self,
        repo: &impl IndexRepository,
        pos: usize,
        new_name: &[u8],
    ) -> Result<(), AddEntryError> {
        let old_name = self.entries[pos].name.clone();
        let mut entry = CacheEntry {
            name: new_name.to_vec(),
            ..self.entries[pos].clone()
        };
        self.invalidate_path(&old_name);
        self.remove_at(pos);
        let refreshed = self
            .refresh_entry(
                repo,
                &entry,
                &MatchOptions::default(),
                &mut LeadingDirs::default(),
            )
            .await;
        match refreshed {
            Refreshed::Updated(updated) => entry = *updated,
            Refreshed::UpToDate => entry.flags |= CE_UPTODATE,
            _ => {}
        }
        let options = AddOptions {
            ok_to_add: true,
            ok_to_replace: true,
            ..AddOptions::default()
        };
        self.add_entry(entry, options, &repo.index_config().paths)
    }

    /// `add_file_to_index`: add the file at `path` to the index and its
    /// contents to the object store.
    ///
    /// * `repo`: the repository.
    /// * `path`: the entry name; a submodule may end in `/`.
    /// * `options`: whether to pretend, to record only the intent, or to
    ///   renormalize.
    pub async fn add_file(
        &mut self,
        repo: &impl IndexRepository,
        path: &[u8],
        options: &AddFileOptions,
    ) -> io::Result<AddedFile> {
        let metadata = fs::symlink_metadata(&worktree_path(repo.worktree(), path))
            .await
            .map_err(|e| {
                let msg = format!("unable to stat '{}': {e}", String::from_utf8_lossy(path));
                io::Error::new(e.kind(), msg)
            })?;
        self.add_with_stat(repo, path, &Stat::from(&metadata), options)
            .await
    }

    /// `add_to_index`: like [`IndexState::add_file`], for a caller that
    /// already has the file's stat data.
    ///
    /// * `repo`: the repository.
    /// * `path`: the entry name; a submodule may end in `/`.
    /// * `stat`: from `lstat` of `path`.
    /// * `options`: as for [`IndexState::add_file`].
    pub async fn add_with_stat(
        &mut self,
        repo: &impl IndexRepository,
        path: &[u8],
        stat: &Stat,
        options: &AddFileOptions,
    ) -> io::Result<AddedFile> {
        let config = *repo.index_config();
        let shown = String::from_utf8_lossy(path);
        let kind = stat.mode & S_IFMT;
        if !matches!(kind, S_IFREG | S_IFLNK | S_IFDIR) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{shown}: can only add regular files, symbolic links or git-directories"),
            ));
        }
        if config.ignore_case {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("cannot add '{shown}': core.ignoreCase is not supported"),
            ));
        }
        let name = if kind == S_IFDIR {
            let len = path.iter().rposition(|&c| c != b'/').map_or(0, |i| i + 1);
            &path[..len]
        } else {
            path
        };
        let mut entry = CacheEntry {
            stat: StatData::default(),
            mode: 0,
            flags: 0,
            oid: self.algo.null_oid(),
            name: name.to_vec(),
        };
        if options.intent_to_add {
            entry.flags |= CE_INTENT_TO_ADD;
        } else {
            fill_stat(&mut entry, stat, config.assume_unchanged);
        }
        let existing = self.name_pos_also_unmerged(name);
        entry.mode = self.mode_from_stat(repo, existing, stat.mode);

        let merged = existing.filter(|&pos| self.entries[pos].stage() == 0);
        if let Some(pos) = merged.filter(|_| !options.renormalize) {
            let match_options = MatchOptions {
                ignore_valid: true,
                ignore_skip_worktree: true,
                racy_is_dirty: true,
                ignore_missing: false,
            };
            let alias = &self.entries[pos];
            if self.match_stat(repo, alias, stat, &match_options).await == 0 {
                let alias = &mut self.entries[pos];
                if !alias.is_gitlink() {
                    alias.flags |= CE_UPTODATE;
                }
                alias.flags |= CE_ADDED;
                return Ok(AddedFile {
                    outcome: AddOutcome::Unchanged,
                    eol_change: None,
                    filter_error: None,
                });
            }
        }
        let hashed = if options.intent_to_add {
            repo.write_object(ObjectType::Blob, b"").await?.into()
        } else {
            index_path(repo, self, name, stat, options)
                .await
                .map_err(|e| {
                    io::Error::new(e.kind(), format!("unable to index file '{shown}': {e}"))
                })?
        };
        entry.oid = hashed.oid;
        entry.flags |= CE_ADDED;
        let was_same = merged.filter(|_| !options.renormalize).is_some_and(|pos| {
            let alias = &self.entries[pos];
            (alias.oid, alias.mode) == (entry.oid, entry.mode)
        });
        if !options.pretend {
            let add = AddOptions {
                ok_to_add: true,
                ok_to_replace: true,
                new_only: options.intent_to_add,
                ..AddOptions::default()
            };
            self.add_entry(entry, add, &config.paths)?;
        }
        let outcome = if was_same {
            AddOutcome::Unchanged
        } else {
            AddOutcome::Added
        };
        Ok(AddedFile {
            outcome,
            eol_change: hashed.eol_change,
            filter_error: hashed.filter_error,
        })
    }
}

impl IndexState {
    /// `ce_mode_from_stat`: the entry mode for a file, taking what the file
    /// system cannot represent from the existing entry.
    fn mode_from_stat(
        &self,
        repo: &impl IndexRepository,
        existing: Option<usize>,
        mode: u32,
    ) -> u32 {
        let config = repo.index_config();
        let old = existing.map(|pos| self.entries[pos].mode);
        let old_kind = old.map(|mode| mode & S_IFMT);
        match old {
            _ if mode & S_IFMT != S_IFREG => create_ce_mode(mode),
            Some(old) if !config.has_symlinks && old_kind == Some(S_IFLNK) => old,
            Some(old) if !config.trust_executable_bit && old_kind == Some(S_IFREG) => old,
            _ if !config.trust_executable_bit => create_ce_mode(0o666),
            _ => create_ce_mode(mode),
        }
    }
}

/// `index_path` from `object-file.c`: the object ID for any kind of file.
#[maybe_async::maybe_async]
async fn index_path(
    repo: &impl IndexRepository,
    index: &IndexState,
    name: &[u8],
    stat: &Stat,
    options: &AddFileOptions,
) -> io::Result<HashedFile> {
    match stat.mode & S_IFMT {
        S_IFLNK => {
            let target = read_link(&worktree_path(repo.worktree(), name)).await?;
            let oid = if options.pretend {
                hash_object(repo.hash_algo(), ObjectType::Blob, &target)
            } else {
                repo.write_object(ObjectType::Blob, &target).await?
            };
            Ok(oid.into())
        }
        S_IFDIR => {
            let head = repo.resolve_gitlink(name).await?;
            head.map(HashedFile::from).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "it does not have a commit checked out",
                )
            })
        }
        _ => {
            let file_options = IndexFileOptions {
                write_object: !options.pretend,
                renormalize: options.renormalize,
            };
            repo.hash_file(index, name, stat, file_options).await
        }
    }
}
