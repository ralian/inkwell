//! Reading packs and their indexes, from `packfile.c`.

use std::collections::VecDeque;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{Object, ObjectType, OidPrefix, corrupt, inflate_exact};
use crate::diff::patch;
use crate::hash::{HashAlgo, ObjectId};
use crate::map::{Access, Map, Sharing};
use crate::tempfile::fs;
use crate::varint::{decode_object_header, decode_varint};
use crate::zlib::{Format, Inflater};

/// `PACK_IDX_SIGNATURE`, which version 1 indexes do not have.
const INDEX_SIGNATURE: &[u8] = b"\xfftOc";
const FANOUT_LEN: usize = 256 * 4;
/// The signature, the version and the number of objects.
const PACK_HEADER_LEN: usize = 12;
const OFS_DELTA: u8 = 6;
const REF_DELTA: u8 = 7;

fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u32::from_be_bytes(*bytes))
}

fn be64(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u64::from_be_bytes(*bytes))
}

/// Map a whole pack or index file.
#[maybe_async::maybe_async]
async fn map_file(path: &Path) -> io::Result<(Map, SystemTime)> {
    let file = fs::open_std(path).await?;
    let metadata = file.metadata()?;
    let len = usize::try_from(metadata.len()).map_err(corrupt)?;
    // SAFETY: git writes packs and indexes to temporary files, renames them
    // into place and never changes them afterwards. Deleting one, as `git
    // repack` does, leaves the mapping intact.
    let map = unsafe { Map::new(&file, 0, len, Access::Read, Sharing::Private)? };
    Ok((map, metadata.modified()?))
}

/// A `.idx` file, version 1 or 2: the sorted object IDs of a pack and
/// their offsets.
struct Index {
    map: Map,
    algo: HashAlgo,
    /// Where the fan-out table starts.
    fanout: usize,
    /// Where the first object ID is.
    names: usize,
    /// The distance between object IDs.
    stride: usize,
    count: usize,
}

impl Index {
    /// `load_idx`: check the header, the fan-out table and the file size.
    fn new(map: Map, algo: HashAlgo) -> io::Result<Self> {
        let rawsz = algo.rawsz();
        let v2 = map.starts_with(INDEX_SIGNATURE);
        if v2 && be32(&map, 4) != Some(2) {
            return Err(corrupt("unsupported index version"));
        }
        let fanout = if v2 { 8 } else { 0 };
        let table = map
            .get(fanout..fanout + FANOUT_LEN)
            .ok_or_else(|| corrupt("the index is too small"))?;
        let counts: Vec<u32> = (0..256).filter_map(|i| be32(table, i * 4)).collect();
        if !counts.is_sorted() {
            return Err(corrupt("the index is not monotonic"));
        }
        let count = counts.last().map_or(0, |&n| n as usize);

        let entry = if v2 { rawsz + 4 + 4 } else { rawsz + 4 };
        let min = (count as u64) * (entry as u64) + (fanout + FANOUT_LEN + 2 * rawsz) as u64;
        let large_offsets = if v2 { count.saturating_sub(1) } else { 0 };
        let max = min + large_offsets as u64 * 8;
        if !(min..=max).contains(&(map.len() as u64)) {
            return Err(corrupt("the index has the wrong size"));
        }
        Ok(Self {
            map,
            algo,
            fanout,
            names: fanout + FANOUT_LEN + if v2 { 0 } else { 4 },
            stride: if v2 { rawsz } else { entry },
            count,
        })
    }

    fn is_v2(&self) -> bool {
        self.fanout != 0
    }

    /// The checksum of the pack, which precedes that of the index.
    fn pack_checksum(&self) -> &[u8] {
        let rawsz = self.algo.rawsz();
        let end = self.map.len() - rawsz;
        &self.map[end - rawsz..end]
    }

    fn name(&self, n: usize) -> &[u8] {
        &self.map[self.names + n * self.stride..][..self.algo.rawsz()]
    }

    /// `bsearch_pack`: the position of an object.
    fn find(&self, oid: &ObjectId) -> Option<usize> {
        self.search(oid)?.ok()
    }

    /// The position of an object, or as `Err` where it would be. `None` if
    /// the fan-out table is damaged.
    fn search(&self, oid: &ObjectId) -> Option<Result<usize, usize>> {
        let raw = oid.as_bytes();
        let first = usize::from(raw[0]);
        let count_to = |byte: usize| be32(&self.map, self.fanout + byte * 4).map(|n| n as usize);
        let mut low = match first {
            0 => 0,
            _ => count_to(first - 1)?,
        };
        let mut high = count_to(first)?;
        while low < high {
            let middle = low + (high - low) / 2;
            match self.name(middle).cmp(raw) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Some(Ok(middle)),
            }
        }
        Some(Err(low))
    }

    /// `nth_packed_object_offset`: where an object is in the pack. `None`
    /// if a 64-bit offset is outside its table.
    fn offset(&self, n: usize) -> Option<u64> {
        if !self.is_v2() {
            return be32(&self.map, self.names + n * self.stride - 4).map(u64::from);
        }
        let offsets = self.names + self.count * (self.algo.rawsz() + 4);
        let offset = be32(&self.map, offsets + n * 4)?;
        if offset >> 31 == 0 {
            return Some(u64::from(offset));
        }
        let large = &self.map[offsets + self.count * 4..self.map.len() - 2 * self.algo.rawsz()];
        be64(large, (offset & 0x7fff_ffff) as usize * 8)
    }
}

/// A pack and its index (`struct packed_git`).
pub(super) struct Pack {
    path: PathBuf,
    map: Map,
    index: Index,
    modified: SystemTime,
    cruft: bool,
}

impl Pack {
    /// `add_packed_git` and `open_packed_git`: map a pack and its index and
    /// check that they belong together.
    ///
    /// * `index_path`: the `.idx` file; the `.pack` file is next to it.
    /// * `algo`: the repository's hash algorithm.
    #[maybe_async::maybe_async]
    pub(super) async fn open(index_path: &Path, algo: HashAlgo) -> io::Result<Self> {
        let path = index_path.with_extension("pack");
        let index = Index::new(map_file(index_path).await?.0, algo)?;
        let (map, modified) = map_file(&path).await?;
        if map.len() < PACK_HEADER_LEN + algo.rawsz() || !map.starts_with(b"PACK") {
            return Err(corrupt("not a pack"));
        }
        if !matches!(be32(&map, 4), Some(2 | 3)) {
            return Err(corrupt("unsupported pack version"));
        }
        if be32(&map, 8).map(|n| n as usize) != Some(index.count)
            || !map.ends_with(index.pack_checksum())
        {
            return Err(corrupt("the pack does not match its index"));
        }
        let mtimes = index_path.with_extension("mtimes");
        let cruft = fs::symlink_metadata(&mtimes).await.is_ok();
        Ok(Self {
            path,
            map,
            index,
            modified,
            cruft,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn modified(&self) -> SystemTime {
        self.modified
    }

    /// Whether this holds unreachable objects, whose times are in a
    /// `.mtimes` file.
    pub(super) fn is_cruft(&self) -> bool {
        self.cruft
    }

    pub(super) fn contains(&self, oid: &ObjectId) -> bool {
        self.index.find(oid).is_some()
    }

    pub(super) fn count(&self) -> usize {
        self.index.count
    }

    /// `for_each_prefixed_object_in_pack`: the objects that start with
    /// `prefix`.
    pub(super) fn with_prefix(&self, prefix: &OidPrefix) -> impl Iterator<Item = ObjectId> {
        let index = &self.index;
        let start = index.search(prefix.first());
        let start = start.map_or(index.count, |found| found.unwrap_or_else(|at| at));
        (start..index.count)
            .map(|n| index.name(n))
            .take_while(|raw| prefix.matches_raw(raw))
            .filter_map(|raw| ObjectId::from_raw(index.algo, raw))
    }

    /// The type of an object, or `None` if it is not in this pack. The
    /// object is not inflated.
    pub(super) fn object_type(&self, oid: &ObjectId) -> io::Result<Option<ObjectType>> {
        let Some(n) = self.index.find(oid) else {
            return Ok(None);
        };
        let mut offset = self.offset(n)?;
        for _ in 0..=self.index.count {
            match self.entry(offset)?.kind {
                EntryKind::Object(kind) => return Ok(Some(kind)),
                EntryKind::Delta { base } => offset = base,
            }
        }
        Err(corrupt("the delta chain is a loop"))
    }

    /// Read an object, or `None` if it is not in this pack.
    pub(super) fn read(&self, oid: &ObjectId) -> io::Result<Option<Object>> {
        self.index
            .find(oid)
            .map(|n| {
                self.offset(n).and_then(|at| self.unpack(at)).map_err(|e| {
                    corrupt(format!(
                        "packed object {oid} (stored in {}) is corrupt: {e}",
                        self.path.display()
                    ))
                })
            })
            .transpose()
    }

    fn offset(&self, n: usize) -> io::Result<usize> {
        self.index
            .offset(n)
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or_else(|| corrupt("the index has an invalid offset"))
    }

    /// The part of the pack that has entries.
    fn entries(&self) -> Range<usize> {
        PACK_HEADER_LEN..self.map.len() - self.index.algo.rawsz()
    }

    /// `unpack_entry`: the object at `offset`, with its deltas applied.
    fn unpack(&self, offset: usize) -> io::Result<Object> {
        let mut deltas = VecDeque::new();
        let mut entry = self.entry(offset)?;
        let kind = loop {
            match entry.kind {
                EntryKind::Object(kind) => break kind,
                // An offset delta points backwards, but ID deltas can form
                // a loop, which is longer than the pack has objects.
                EntryKind::Delta { .. } if deltas.len() >= self.index.count => {
                    return Err(corrupt("the delta chain is a loop"));
                }
                EntryKind::Delta { base } => {
                    let next = self.entry(base)?;
                    deltas.push_front(std::mem::replace(&mut entry, next));
                }
            }
        };
        let data = deltas.iter().try_fold(entry.inflate()?, |base, delta| {
            patch(&base, &delta.inflate()?).ok_or_else(|| corrupt("failed to apply delta"))
        })?;
        Ok((kind, data))
    }

    /// `unpack_object_header` and `get_delta_base`: the entry at `offset`.
    fn entry(&self, offset: usize) -> io::Result<Entry<'_>> {
        let entries = self.entries();
        let data = self
            .map
            .get(offset..entries.end)
            .filter(|_| entries.contains(&offset))
            .ok_or_else(|| corrupt("an offset is outside the pack"))?;
        let (code, size, used) =
            decode_object_header(data).ok_or_else(|| corrupt("invalid entry header"))?;
        let size = usize::try_from(size).map_err(corrupt)?;
        let data = &data[used..];
        let (kind, used) = match code {
            1 => (EntryKind::Object(ObjectType::Commit), 0),
            2 => (EntryKind::Object(ObjectType::Tree), 0),
            3 => (EntryKind::Object(ObjectType::Blob), 0),
            4 => (EntryKind::Object(ObjectType::Tag), 0),
            OFS_DELTA => decode_varint(data)
                .and_then(|(distance, used)| {
                    let distance = usize::try_from(distance).ok().filter(|&d| d != 0)?;
                    let base = offset.checked_sub(distance)?;
                    Some((EntryKind::Delta { base }, used))
                })
                .ok_or_else(|| corrupt("invalid delta base offset"))?,
            REF_DELTA => {
                let algo = self.index.algo;
                let n = ObjectId::from_raw(algo, data)
                    .and_then(|base| self.index.find(&base))
                    .ok_or_else(|| corrupt("a delta base is not in the pack"))?;
                let base = self.offset(n)?;
                (EntryKind::Delta { base }, algo.rawsz())
            }
            _ => return Err(corrupt(format!("unknown object type {code}"))),
        };
        let data = &data[used..];
        Ok(Entry { kind, size, data })
    }
}

enum EntryKind {
    Object(ObjectType),
    /// A delta against the entry at offset `base`.
    Delta {
        base: usize,
    },
}

/// One entry of a pack, still compressed.
struct Entry<'a> {
    kind: EntryKind,
    /// The length of the object or delta once inflated.
    size: usize,
    /// The compressed data and the rest of the pack.
    data: &'a [u8],
}

impl Entry<'_> {
    /// `unpack_compressed_entry`.
    fn inflate(&self) -> io::Result<Vec<u8>> {
        let mut inflater = Inflater::new(Format::Zlib);
        inflate_exact(&mut inflater, self.data, Vec::new(), self.size).map(|(data, _)| data)
    }
}
