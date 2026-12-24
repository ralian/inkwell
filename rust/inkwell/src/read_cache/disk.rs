//! The index file format: `do_read_index`, `do_write_index` and the
//! functions around them.

use std::io;
use std::path::Path;

use super::{
    CE_ENTRY_ADDED, CE_ENTRY_CHANGED, CE_ENTRY_REMOVED, CE_EXTENDED, CE_EXTENDED_FLAGS, CE_REMOVE,
    CE_STAGEMASK, CE_UPTODATE, CE_VALID, CacheEntry, IndexConfig, IndexRepository, IndexState,
    RawExtension, RefreshIssue, RefreshOptions,
};
use crate::cache_tree::CacheTree;
use crate::csum_file::{HashFile, HashFileOptions, Sink, Trailer, checksum_valid};
use crate::hash::{HashAlgo, HashCtx, ObjectId};
use crate::lockfile::{LockFile, LockRepository, hold_locked_index};
use crate::statinfo::{CacheTime, StatData};
use crate::tempfile::fs;
use crate::varint::{decode_varint, push_varint};

/// `CACHE_SIGNATURE`.
const SIGNATURE: &[u8; 4] = b"DIRC";
/// `sizeof(struct cache_header)`.
const HEADER_LEN: usize = 12;
/// `offsetof(struct ondisk_cache_entry, data)`.
const STAT_LEN: usize = 40;
/// `CE_NAMEMASK`: the name length in the first flag word.
const NAME_MASK: u32 = 0x0fff;
/// `INDEX_FORMAT_LB` to `INDEX_FORMAT_UB`.
const FORMATS: std::ops::RangeInclusive<u32> = 2..=4;
/// `INDEX_FORMAT_DEFAULT`.
const DEFAULT_FORMAT: u32 = 3;
/// `THREAD_COST`: entries that make a reader thread worthwhile.
const THREAD_COST: usize = 10_000;
/// `IEOT_VERSION`.
const IEOT_VERSION: u32 = 1;

const EXT_TREE: &[u8; 4] = b"TREE";
pub(super) const EXT_RESOLVE_UNDO: &[u8; 4] = b"REUC";
const EXT_UNTRACKED: &[u8; 4] = b"UNTR";
const EXT_FSMONITOR: &[u8; 4] = b"FSMN";
const EXT_SPARSE_DIRECTORIES: &[u8; 4] = b"sdir";
const EXT_END_OF_INDEX_ENTRIES: &[u8; 4] = b"EOIE";
const EXT_INDEX_ENTRY_OFFSET_TABLE: &[u8; 4] = b"IEOT";

/// Checks that git makes only for `git fsck`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadOptions {
    /// `verify_index_checksum`: check the hash at the end of the file.
    pub verify_checksum: bool,
    /// `verify_ce_order`: check that the entries are sorted.
    pub verify_order: bool,
}

/// How [`IndexState::write_locked`] writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// `SKIP_IF_UNCHANGED`: release the lock without writing if nothing
    /// changed since the index was read.
    pub skip_if_unchanged: bool,
}

impl IndexState {
    /// `read_index_from`: read the index file at `path`.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `path`: usually `.git/index`. A missing file is an empty index.
    /// * `options`: extra checks.
    ///
    /// Fails if the file is corrupt or needs an extension that is not
    /// supported. That includes `link`: split indexes are not ported.
    #[maybe_async::maybe_async]
    pub async fn read(algo: HashAlgo, path: &Path, options: &ReadOptions) -> io::Result<Self> {
        let (metadata, data) = match fs::read_with_metadata(path).await {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut index = Self::new(algo);
                index.on_disk = true;
                return Ok(index);
            }
            Err(e) => return Err(annotate(path, e, "index file open failed")),
        };
        let mut index = Self::parse(algo, &data, options)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        index.record_file(StatData::fill(&metadata));
        Ok(index)
    }

    /// `do_read_index` without the file: parse the contents of an index
    /// file.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `data`: the whole file.
    /// * `options`: extra checks.
    ///
    /// The result has no time stamp, so no entry counts as racily clean;
    /// [`IndexState::read`] takes it from the file.
    pub fn parse(algo: HashAlgo, data: &[u8], options: &ReadOptions) -> io::Result<Self> {
        let body = data
            .len()
            .checked_sub(algo.rawsz())
            .filter(|&len| len >= HEADER_LEN)
            .map(|len| &data[..len])
            .ok_or_else(|| corrupt("index file smaller than expected"))?;
        let mut index = Self::new(algo);
        index.oid = ObjectId::from_raw(algo, &data[body.len()..]).expect("length checked");
        let mut reader = Reader(body);
        if reader.take(SIGNATURE.len()) != Some(SIGNATURE) {
            return Err(corrupt("index file corrupt: bad signature"));
        }
        let (version, count) = reader.be32().zip(reader.be32()).expect("length checked");
        if !FORMATS.contains(&version) {
            return Err(corrupt(format!(
                "index file corrupt: bad index version {version}"
            )));
        }
        if options.verify_checksum && !index.oid.is_null() && checksum_valid(algo, data).is_none() {
            return Err(corrupt("index file corrupt: bad index file sha1 signature"));
        }
        index.version = Some(version);
        index.on_disk = true;

        let smallest_entry = STAT_LEN + algo.rawsz() + 2;
        index.entries = Vec::with_capacity((count as usize).min(body.len() / smallest_entry));
        for _ in 0..count {
            let entry = reader.entry(algo, version, index.entries.last())?;
            index.sparse |= entry.is_sparse_dir();
            index.entries.push(entry);
        }
        while reader.0.len() >= 8 {
            let (signature, data) = reader
                .extension()
                .ok_or_else(|| corrupt("index file corrupt: truncated extension"))?;
            index.read_extension(signature, data)?;
        }
        if options.verify_order {
            index.check_order()?;
        }
        Ok(index)
    }

    /// `read_index_extension`.
    fn read_extension(&mut self, signature: [u8; 4], data: &[u8]) -> io::Result<()> {
        const MOVED: u32 = CE_ENTRY_ADDED | CE_ENTRY_REMOVED;
        let mut keep = |stale_after| {
            self.extensions.push(RawExtension {
                signature,
                data: data.to_vec(),
                stale_after,
            });
        };
        match &signature {
            EXT_TREE => self.cache_tree = CacheTree::parse(self.algo, data),
            EXT_RESOLVE_UNDO => keep(0),
            EXT_UNTRACKED => keep(MOVED),
            EXT_FSMONITOR => keep(MOVED | CE_ENTRY_CHANGED),
            EXT_SPARSE_DIRECTORIES => self.sparse = true,
            [b'A'..=b'Z', ..] => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "index uses {} extension, which we do not understand",
                        signature.escape_ascii()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// `check_ce_order`.
    fn check_order(&self) -> io::Result<()> {
        self.entries.windows(2).try_for_each(|pair| {
            let (ce, next) = (&pair[0], &pair[1]);
            let name = String::from_utf8_lossy(&ce.name);
            match ce.name.cmp(&next.name) {
                std::cmp::Ordering::Less => Ok(()),
                std::cmp::Ordering::Greater => Err(corrupt("unordered stage entries in index")),
                _ if ce.stage() == 0 => Err(corrupt(format!(
                    "multiple stage entries for merged file '{name}'"
                ))),
                _ if ce.stage() > next.stage() => {
                    Err(corrupt(format!("unordered stage entries for '{name}'")))
                }
                _ => Ok(()),
            }
        })
    }

    /// Remember the file this index was read from or written to.
    fn record_file(&mut self, stat: StatData) {
        self.timestamp = stat.mtime;
        self.file_stat = stat;
        self.on_disk = true;
    }
}

/// The unread part of an index file, without its checksum.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(len)?;
        self.0 = tail;
        Some(head)
    }

    fn be16(&mut self) -> Option<u32> {
        let bytes = self.take(2)?.try_into().ok()?;
        Some(u16::from_be_bytes(bytes).into())
    }

    fn be32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn time(&mut self) -> Option<CacheTime> {
        Some(CacheTime {
            sec: self.be32()?,
            nsec: self.be32()?,
        })
    }

    fn extension(&mut self) -> Option<([u8; 4], &'a [u8])> {
        let signature = self.take(4)?.try_into().ok()?;
        let len = self.be32()?;
        Some((signature, self.take(len as usize)?))
    }

    /// `create_from_disk`: the next entry.
    fn entry(
        &mut self,
        algo: HashAlgo,
        version: u32,
        previous: Option<&CacheEntry>,
    ) -> io::Result<CacheEntry> {
        let truncated = || corrupt("index file corrupt: truncated entry");
        let start = self.0.len();
        let (mut entry, len) = self.entry_fields(algo).ok_or_else(truncated)?;
        if entry.flags & CE_EXTENDED != 0 {
            let extended = self.be16().ok_or_else(truncated)? << 16;
            if extended & !CE_EXTENDED_FLAGS != 0 {
                return Err(corrupt(format!(
                    "unknown index entry format 0x{extended:08x}"
                )));
            }
            entry.flags |= extended;
        }
        if version == 4 {
            let (strip, used) = decode_varint(self.0).ok_or_else(truncated)?;
            self.take(used);
            if let Some(previous) = previous {
                let keep = usize::try_from(strip)
                    .ok()
                    .and_then(|strip| previous.name.len().checked_sub(strip))
                    .ok_or_else(|| {
                        corrupt(format!(
                            "malformed name field in the index, near path '{}'",
                            String::from_utf8_lossy(&previous.name)
                        ))
                    })?;
                entry.name.extend_from_slice(&previous.name[..keep]);
            }
        }
        let suffix_len = if len == NAME_MASK as usize {
            self.0.iter().position(|&c| c == 0)
        } else {
            len.checked_sub(entry.name.len())
        };
        let suffix = suffix_len
            .and_then(|len| self.take(len))
            .ok_or_else(truncated)?;
        entry.name.extend_from_slice(suffix);
        let padding = if version == 4 {
            1
        } else {
            padding_len(start - self.0.len())
        };
        self.take(padding)
            .filter(|padding| padding[0] == 0)
            .ok_or_else(truncated)?;
        Ok(entry)
    }

    /// The part of an entry before its extended flags, and the name length
    /// from its flags.
    fn entry_fields(&mut self, algo: HashAlgo) -> Option<(CacheEntry, usize)> {
        let (ctime, mtime) = (self.time()?, self.time()?);
        let (dev, ino, mode) = (self.be32()?, self.be32()?, self.be32()?);
        let (uid, gid, size) = (self.be32()?, self.be32()?, self.be32()?);
        let oid = ObjectId::from_raw(algo, self.take(algo.rawsz())?)?;
        let flags = self.be16()?;
        let entry = CacheEntry {
            stat: StatData {
                ctime,
                mtime,
                dev,
                ino,
                uid,
                gid,
                size,
            },
            mode,
            flags: flags & !NAME_MASK,
            oid,
            name: Vec::new(),
        };
        Some((entry, (flags & NAME_MASK) as usize))
    }
}

/// `align_padding_size`: the 1 to 8 NULs after an entry of `len` bytes in
/// versions 2 and 3.
fn padding_len(len: usize) -> usize {
    8 - len % 8
}

/// `copy_cache_entry_to_ondisk`: append the fixed part of `entry`.
fn push_entry_fields(out: &mut Vec<u8>, entry: &CacheEntry) {
    let stat = &entry.stat;
    let words = [
        stat.ctime.sec,
        stat.ctime.nsec,
        stat.mtime.sec,
        stat.mtime.nsec,
        stat.dev,
        stat.ino,
        entry.mode,
        stat.uid,
        stat.gid,
        stat.size,
    ];
    out.extend(words.into_iter().flat_map(u32::to_be_bytes));
    out.extend_from_slice(entry.oid.as_bytes());
    let stored = entry.flags & (CE_STAGEMASK | CE_EXTENDED | CE_VALID);
    let name_len = entry.name.len().min(NAME_MASK as usize) as u32;
    out.extend_from_slice(&((stored | name_len) as u16).to_be_bytes());
    if entry.has(CE_EXTENDED) {
        let extended = (entry.flags & CE_EXTENDED_FLAGS) >> 16;
        out.extend_from_slice(&(extended as u16).to_be_bytes());
    }
}

/// `ce_write_entry`: append `entry`. `previous` is the name before it in
/// version 4, which this updates.
fn push_entry(out: &mut Vec<u8>, entry: &CacheEntry, previous: Option<&mut Vec<u8>>) {
    let start = out.len();
    push_entry_fields(out, entry);
    let Some(previous) = previous else {
        out.extend_from_slice(&entry.name);
        out.resize(out.len() + padding_len(out.len() - start), 0);
        return;
    };
    let common = previous
        .iter()
        .zip(&entry.name)
        .take_while(|(a, b)| a == b)
        .count();
    push_varint(out, (previous.len() - common) as u64);
    out.extend_from_slice(&entry.name[common..]);
    out.push(0);
    previous.clone_from(&entry.name);
}

/// The settings that decide which of the `EOIE` and `IEOT` extensions are
/// written.
impl IndexConfig {
    /// `!repo_config_get_index_threads(&val) && val != 1`.
    fn wants_threads(&self) -> bool {
        self.threads.is_some_and(|n| n != 1)
    }

    /// `record_eoie`.
    fn records_end_of_entries(&self) -> bool {
        self.record_end_of_index_entries
            .unwrap_or_else(|| self.wants_threads())
    }

    /// The number of entries per `IEOT` block, or `None` to write no table.
    fn offset_table_block(&self, entries: usize) -> Option<usize> {
        if !self.wants_threads() || self.record_offset_table == Some(false) {
            return None;
        }
        let blocks = match self.threads? {
            0 => {
                let cpus = std::thread::available_parallelism().map_or(1, usize::from);
                (entries / THREAD_COST).min(cpus - 1)
            }
            threads => entries.min(threads as usize),
        };
        (blocks > 1).then(|| entries.div_ceil(blocks))
    }
}

/// `write_index_ext_header` and the extension's contents. `eoie` hashes
/// the headers.
#[maybe_async::maybe_async]
async fn write_extension<W: Sink>(
    file: &mut HashFile<W>,
    eoie: Option<&mut HashCtx>,
    signature: &[u8; 4],
    data: &[u8],
) -> io::Result<()> {
    let len = u32::try_from(data.len()).map_err(|_| corrupt("index extension is too large"))?;
    let header = [*signature, len.to_be_bytes()].concat();
    if let Some(eoie) = eoie {
        eoie.update(&header);
    }
    file.write(&header).await?;
    file.write(data).await
}

#[maybe_async::maybe_async]
impl IndexState {
    /// `write_locked_index` with `COMMIT_LOCK`: write the index to the
    /// lock file and rename it into place.
    ///
    /// * `repo`: the repository, whose work tree is read again for entries
    ///   as new as the index file ([`IndexState::has_racy_timestamp`]).
    /// * `lock`: the held lock, from
    ///   [`hold_locked_index`]. It is released in every case.
    /// * `options`: whether to skip the write if nothing changed.
    ///
    /// Returns whether the index was written. Git then runs the
    /// `post-index-change` hook; that is left to the caller, with
    /// [`Hooks::run`](crate::hook::Hooks::run).
    pub async fn write_locked(
        &mut self,
        repo: &impl IndexRepository,
        mut lock: LockFile,
        options: &WriteOptions,
    ) -> io::Result<bool> {
        if options.skip_if_unchanged && self.changes == 0 {
            lock.rollback().await?;
            return Ok(false);
        }
        self.write_to_lock(repo, &mut lock).await?;
        lock.commit().await?;
        Ok(true)
    }

    /// `write_locked_index` without `COMMIT_LOCK`: write the index to the
    /// lock file and close it, keeping the lock.
    ///
    /// * `repo`: the repository.
    /// * `lock`: the held lock, still open. For git's
    ///   `set_alternate_index_output`, follow with
    ///   [`LockFile::commit_to`].
    pub async fn write_to_lock(
        &mut self,
        repo: &impl IndexRepository,
        lock: &mut LockFile,
    ) -> io::Result<()> {
        self.smudge_racy_entries(repo).await;
        let name = lock.path().display().to_string();
        let file = lock
            .file()
            .ok_or_else(|| io::Error::other(format!("'{name}' is already closed")))?;
        self.write_to(repo.index_config(), file, name).await?;
        lock.close().await?;
        let metadata = fs::metadata(lock.path()).await?;
        self.record_file(StatData::fill(&metadata));
        Ok(())
    }

    /// `do_write_index`, up to closing the file.
    async fn write_to(
        &mut self,
        config: &IndexConfig,
        file: &mut fs::File,
        name: String,
    ) -> io::Result<()> {
        let options = HashFileOptions {
            skip_hash: config.skip_hash,
            ..HashFileOptions::default()
        };
        let mut drop_cache_tree = false;
        for entry in self.entries.iter_mut() {
            entry.flags &= !CE_EXTENDED;
            if entry.has(CE_EXTENDED_FLAGS) {
                entry.flags |= CE_EXTENDED;
            }
            if entry.oid.is_null() && !entry.has(CE_REMOVE) {
                if !config.allow_null_oid {
                    return Err(corrupt(format!(
                        "cache entry has null sha1: {}",
                        String::from_utf8_lossy(&entry.name)
                    )));
                }
                drop_cache_tree = true;
            }
        }
        let version = self.choose_version(config);
        self.version = Some(version);

        let mut file = HashFile::with_options(self.algo, file, name, &options);
        let count = self.entries.iter().filter(|ce| !ce.has(CE_REMOVE)).count();
        let count = u32::try_from(count).map_err(|_| corrupt("too many index entries"))?;
        file.write(SIGNATURE).await?;
        file.write_be32(version).await?;
        file.write_be32(count).await?;
        let offset_table = self.write_entries(config, version, &mut file).await?;

        let end_of_entries = file.total();
        let mut eoie = config
            .records_end_of_entries()
            .then(|| HashCtx::new(self.algo));
        if let Some(table) = offset_table {
            write_extension(
                &mut file,
                eoie.as_mut(),
                EXT_INDEX_ENTRY_OFFSET_TABLE,
                &table,
            )
            .await?;
        }
        if let Some(tree) = self.cache_tree.as_ref().filter(|_| !drop_cache_tree) {
            write_extension(&mut file, eoie.as_mut(), EXT_TREE, &tree.to_bytes()).await?;
        }
        for signature in [EXT_RESOLVE_UNDO, EXT_UNTRACKED, EXT_FSMONITOR] {
            let current = self
                .extensions
                .iter()
                .find(|ext| ext.signature == *signature && ext.stale_after & self.changes == 0);
            if let Some(ext) = current {
                write_extension(&mut file, eoie.as_mut(), signature, &ext.data).await?;
            }
        }
        if self.sparse {
            write_extension(&mut file, eoie.as_mut(), EXT_SPARSE_DIRECTORIES, &[]).await?;
        }
        if let Some(eoie) = eoie {
            let mut data = file_offset(end_of_entries)?.to_be_bytes().to_vec();
            data.extend_from_slice(eoie.finalize().as_bytes());
            write_extension(&mut file, None, EXT_END_OF_INDEX_ENTRIES, &data).await?;
        }
        let (oid, file) = file.finalize(Trailer::Write).await?;
        if config.fsync {
            file.sync_all().await?;
        }
        self.oid = oid;
        Ok(())
    }

    /// The loop over the entries in `do_write_index`. Returns the contents
    /// of the `IEOT` extension if one is wanted.
    async fn write_entries<W: Sink>(
        &self,
        config: &IndexConfig,
        version: u32,
        file: &mut HashFile<W>,
    ) -> io::Result<Option<Vec<u8>>> {
        let block_len = config.offset_table_block(self.entries.len());
        let mut table = IEOT_VERSION.to_be_bytes().to_vec();
        let mut block = (file.total(), 0u32);
        let mut previous = (version == 4).then(Vec::new);
        let mut buf = Vec::new();
        let written = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, ce)| !ce.has(CE_REMOVE));
        for (i, entry) in written {
            if i > 0 && block_len.is_some_and(|len| i % len == 0) {
                push_block(&mut table, block)?;
                block = (file.total(), 0);
                // A reader may start here, without the previous name, so
                // share nothing with it.
                if let Some(first) = previous.as_mut().and_then(|name| name.first_mut()) {
                    *first = 0;
                }
            }
            buf.clear();
            push_entry(&mut buf, entry, previous.as_mut());
            file.write(&buf).await?;
            block.1 += 1;
        }
        if block.1 > 0 {
            push_block(&mut table, block)?;
        }
        Ok(block_len.map(|_| table))
    }

    /// `repo_update_index_if_able`: write the index if that is useful and
    /// nobody else has replaced the file, and otherwise release the lock.
    ///
    /// * `repo`: the repository.
    /// * `lock`: the held lock on the file this index was read from.
    pub async fn update_if_able(
        &mut self,
        repo: &impl IndexRepository,
        lock: LockFile,
    ) -> io::Result<()> {
        let useful = self.needs_write(repo.index_config());
        if useful && self.is_current(lock.locked_path()).await {
            self.write_locked(repo, lock, &WriteOptions::default())
                .await?;
            Ok(())
        } else {
            lock.rollback().await
        }
    }

    /// `repo_lock_and_update_index_if_able`: like
    /// [`IndexState::update_if_able`], taking the lock only if it is needed.
    /// A lock held by someone else is not an error.
    ///
    /// * `repo`: the repository this index was read from.
    pub async fn lock_and_update_if_able<R>(&mut self, repo: &R) -> io::Result<()>
    where
        R: IndexRepository + LockRepository,
    {
        if !self.needs_write(repo.index_config()) {
            return Ok(());
        }
        match hold_locked_index(repo).await {
            Ok(lock) => self.update_if_able(repo, lock).await,
            Err(_) => Ok(()),
        }
    }

    /// `repo_refresh_and_write_index`: refresh under the lock, then write.
    ///
    /// * `repo`: the repository.
    /// * `refresh`: options for [`IndexState::refresh`].
    /// * `write`: options for [`IndexState::write_locked`].
    /// * `gentle`: refresh in memory only if the lock cannot be taken,
    ///   instead of failing.
    /// * `matches`: which entries to refresh, git's pathspec.
    ///
    /// Returns the paths that do not match the work tree.
    pub async fn refresh_and_write<R>(
        &mut self,
        repo: &R,
        refresh: &RefreshOptions,
        write: &WriteOptions,
        gentle: bool,
        matches: impl Fn(&CacheEntry) -> bool,
    ) -> io::Result<Vec<RefreshIssue>>
    where
        R: IndexRepository + LockRepository,
    {
        let lock = match hold_locked_index(repo).await {
            Ok(lock) => Some(lock),
            Err(_) if gentle => None,
            Err(e) => return Err(e.into()),
        };
        let issues = self.refresh(repo, refresh, matches).await;
        if let Some(lock) = lock {
            self.write_locked(repo, lock, write).await?;
        }
        Ok(issues)
    }

    /// `verify_index_from`: whether the file at `path` is still the one
    /// this index was read from or written to. Any error means no.
    ///
    /// * `path`: the index file.
    ///
    /// An index without a checksum (`index.skipHash`) is recognized by its
    /// stat data instead, whatever `core.checkStat` says.
    pub async fn is_current(&self, path: &Path) -> bool {
        if !self.on_disk {
            return false;
        }
        let Ok((metadata, data)) = fs::read_with_metadata(path).await else {
            return false;
        };
        if self.oid.is_null() {
            let now = StatData {
                ctime: self.file_stat.ctime,
                ..StatData::fill(&metadata)
            };
            return now == self.file_stat;
        }
        data.len() >= HEADER_LEN + self.algo.rawsz() && data.ends_with(self.oid.as_bytes())
    }
}

impl IndexState {
    /// `get_index_format_default`, and the choice between versions 2 and 3.
    fn choose_version(&self, config: &IndexConfig) -> u32 {
        let wanted = self.version.unwrap_or_else(|| {
            config
                .index_version
                .filter(|version| FORMATS.contains(version))
                .unwrap_or(DEFAULT_FORMAT)
        });
        match wanted {
            4 => 4,
            _ if self.entries.iter().any(|ce| ce.has(CE_EXTENDED)) => 3,
            _ => 2,
        }
    }

    /// `index_needs_write`: whether anything changed, or an entry is racily
    /// clean and writing would settle it.
    ///
    /// * `config`: the repository's settings.
    pub fn needs_write(&self, config: &IndexConfig) -> bool {
        self.changes != 0 || self.has_racy_timestamp(&config.stat)
    }

    /// The entries that `ce_smudge_racily_clean_entry` has to look at.
    pub(super) fn racy_positions(&self, config: &IndexConfig) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, ce)| {
                !ce.has(CE_REMOVE | CE_UPTODATE) && self.is_racy_timestamp(ce, &config.stat)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

/// One entry of `write_ieot_extension`.
fn push_block(table: &mut Vec<u8>, (offset, count): (u64, u32)) -> io::Result<()> {
    table.extend_from_slice(&file_offset(offset)?.to_be_bytes());
    table.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

fn file_offset(offset: u64) -> io::Result<u32> {
    u32::try_from(offset).map_err(|_| corrupt("index file is too large for its offset tables"))
}

fn annotate(path: &Path, error: io::Error, msg: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {msg}: {error}", path.display()))
}

fn corrupt(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}
