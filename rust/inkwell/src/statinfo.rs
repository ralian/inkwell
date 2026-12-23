//! Cached `stat` data, from git's `statinfo.c` and `statinfo.h`.
//!
//! The index remembers what `lstat` said about each file when it was last
//! known to match, so that an unchanged file can be recognized without
//! reading it. `struct stat_validity` is not ported yet; only the refs code
//! uses it.

use std::fs::Metadata;

/// `S_IFMT`: the file-type bits of a mode.
pub const S_IFMT: u32 = 0o170000;
/// `S_IFREG`: a regular file.
pub const S_IFREG: u32 = 0o100000;
/// `S_IFLNK`: a symbolic link.
pub const S_IFLNK: u32 = 0o120000;
/// `S_IFDIR`: a directory. As the whole mode of an index entry, a sparse
/// directory.
pub const S_IFDIR: u32 = 0o040000;
/// `S_IFGITLINK`: a submodule's commit.
pub const S_IFGITLINK: u32 = 0o160000;

/// The modification time differs.
pub const MTIME_CHANGED: u32 = 0x0001;
/// The status-change time differs.
pub const CTIME_CHANGED: u32 = 0x0002;
/// The user or group ID differs.
pub const OWNER_CHANGED: u32 = 0x0004;
/// The executable bit differs.
pub const MODE_CHANGED: u32 = 0x0008;
/// The inode number differs.
pub const INODE_CHANGED: u32 = 0x0010;
/// The size or the contents differ.
pub const DATA_CHANGED: u32 = 0x0020;
/// The file type differs.
pub const TYPE_CHANGED: u32 = 0x0040;

/// `struct cache_time`: a time stamp cut to 32 bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct CacheTime {
    /// Seconds since the epoch, modulo 2^32.
    pub sec: u32,
    /// Nanoseconds within the second.
    pub nsec: u32,
}

/// `struct stat_data`: the parts of a `struct stat` that the index keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatData {
    /// Status-change time.
    pub ctime: CacheTime,
    /// Modification time.
    pub mtime: CacheTime,
    /// Low 32 bits of the device number.
    pub dev: u32,
    /// Low 32 bits of the inode number.
    pub ino: u32,
    /// Owner's user ID.
    pub uid: u32,
    /// Owner's group ID.
    pub gid: u32,
    /// Low 32 bits of the size; `0` also marks an entry that must be
    /// compared by content. See [`StatData::fill`].
    pub size: u32,
}

/// The fields of `struct stat` that git reads: the mode and the rest as
/// [`StatData`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    /// `st_mode`: type and permission bits.
    pub mode: u32,
    /// The size before it is cut to 32 bits.
    pub size: u64,
    /// Everything the index stores.
    pub data: StatData,
}

/// The settings that say which differences count: `core.trustctime`,
/// `core.checkStat` and `core.useNanosec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatPolicy {
    /// `core.trustctime`: compare the status-change time.
    pub trust_ctime: bool,
    /// `core.checkStat` is `default`, not `minimal`: compare the owner, the
    /// inode, the status-change time and nanoseconds.
    pub check_stat: bool,
    /// `core.useNanosec`: compare nanoseconds.
    pub use_nanosec: bool,
}

impl Default for StatPolicy {
    fn default() -> Self {
        Self {
            trust_ctime: true,
            check_stat: true,
            use_nanosec: false,
        }
    }
}

impl StatData {
    /// `fill_stat_data`: the data to store for `metadata`.
    ///
    /// * `metadata`: from `lstat`, `stat` or `fstat`.
    ///
    /// A size that is a non-zero multiple of 4 GiB is stored as
    /// `0x80000000`, so that it is not mistaken for zero.
    pub fn fill(metadata: &Metadata) -> Self {
        Stat::from(metadata).data
    }

    /// `match_stat_data`: how `self` differs from `stat`.
    ///
    /// * `stat`: the file now.
    /// * `policy`: which fields count.
    ///
    /// Returns a combination of [`MTIME_CHANGED`], [`CTIME_CHANGED`],
    /// [`OWNER_CHANGED`], [`INODE_CHANGED`] and [`DATA_CHANGED`], or `0`.
    pub fn changes(&self, stat: &Stat, policy: &StatPolicy) -> u32 {
        let now = &stat.data;
        let nanosec = policy.use_nanosec && policy.check_stat;
        let ctime = policy.trust_ctime && policy.check_stat;
        [
            (self.mtime.sec != now.mtime.sec, MTIME_CHANGED),
            (nanosec && self.mtime.nsec != now.mtime.nsec, MTIME_CHANGED),
            (ctime && self.ctime.sec != now.ctime.sec, CTIME_CHANGED),
            (
                ctime && nanosec && self.ctime.nsec != now.ctime.nsec,
                CTIME_CHANGED,
            ),
            (
                policy.check_stat && (self.uid, self.gid) != (now.uid, now.gid),
                OWNER_CHANGED,
            ),
            (policy.check_stat && self.ino != now.ino, INODE_CHANGED),
            (self.size != now.size, DATA_CHANGED),
        ]
        .into_iter()
        .filter_map(|(differs, flag)| differs.then_some(flag))
        .fold(0, |changed, flag| changed | flag)
    }
}

/// `munge_st_size`.
fn munge_size(size: u64) -> u32 {
    match size as u32 {
        0 if size != 0 => 0x8000_0000,
        low => low,
    }
}

impl From<&Metadata> for Stat {
    #[cfg(unix)]
    fn from(metadata: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            mode: metadata.mode(),
            size: metadata.size(),
            data: StatData {
                ctime: CacheTime {
                    sec: metadata.ctime() as u32,
                    nsec: metadata.ctime_nsec() as u32,
                },
                mtime: CacheTime {
                    sec: metadata.mtime() as u32,
                    nsec: metadata.mtime_nsec() as u32,
                },
                dev: metadata.dev() as u32,
                ino: metadata.ino() as u32,
                uid: metadata.uid(),
                gid: metadata.gid(),
                size: munge_size(metadata.size()),
            },
        }
    }

    #[cfg(not(unix))]
    fn from(metadata: &Metadata) -> Self {
        let time = |time: std::io::Result<std::time::SystemTime>| {
            time.ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or_else(CacheTime::default, |d| CacheTime {
                    sec: d.as_secs() as u32,
                    nsec: d.subsec_nanos(),
                })
        };
        let mode = match metadata.file_type() {
            t if t.is_symlink() => S_IFLNK | 0o777,
            t if t.is_dir() => S_IFDIR | 0o755,
            _ => S_IFREG | 0o644,
        };
        Self {
            mode,
            size: metadata.len(),
            data: StatData {
                ctime: time(metadata.created()),
                mtime: time(metadata.modified()),
                size: munge_size(metadata.len()),
                ..StatData::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiples_of_4_gib_are_not_zero() {
        assert_eq!(munge_size(0), 0);
        assert_eq!(munge_size(1 << 32), 0x8000_0000);
        assert_eq!(munge_size((1 << 32) + 5), 5);
    }

    #[test]
    fn policy_selects_the_fields_compared() {
        let now = Stat::default();
        let old = StatData {
            ctime: CacheTime { sec: 1, nsec: 0 },
            mtime: CacheTime { sec: 0, nsec: 1 },
            ino: 1,
            uid: 1,
            ..StatData::default()
        };
        let default = StatPolicy::default();
        let all = CTIME_CHANGED | OWNER_CHANGED | INODE_CHANGED;
        assert_eq!(old.changes(&now, &default), all);
        let nanosec = StatPolicy {
            use_nanosec: true,
            ..default
        };
        assert_eq!(old.changes(&now, &nanosec), all | MTIME_CHANGED);
        let minimal = StatPolicy {
            check_stat: false,
            ..nanosec
        };
        assert_eq!(old.changes(&now, &minimal), 0);
    }
}
