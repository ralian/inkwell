//! The `packed-refs` file, from `refs/packed-backend.c`.

use std::io;
use std::ops::Range;
use std::path::Path;

use super::parse_oid;
use crate::ctype::is_space;
use crate::hash::{HashAlgo, ObjectId};
use crate::statinfo::Stat;
use crate::tempfile::fs;

const HEADER: &[u8] = b"# pack-refs with:";

/// `struct snapshot`: the contents of `packed-refs`, or of no file.
#[derive(Default)]
pub struct Packed {
    /// The file that was read, to notice when it is replaced.
    stat: Option<Stat>,
    data: Vec<u8>,
    /// Sorted by name.
    records: Vec<Record>,
    /// The words in the header that say which tags are peeled.
    traits: Vec<&'static str>,
}

/// One ref in `packed-refs`.
pub struct Record {
    pub oid: ObjectId,
    pub peeled: Option<ObjectId>,
    name: Range<usize>,
    /// Its lines, with the peeled ID if there is one.
    lines: Range<usize>,
}

impl Packed {
    /// `validate_snapshot`: `packed-refs` at `path`, if it is not the file
    /// that `self` was read from.
    #[maybe_async::maybe_async]
    pub async fn reread(&self, path: &Path, algo: HashAlgo) -> io::Result<Option<Self>> {
        let now = match fs::metadata(path).await {
            Ok(metadata) => Some(Stat::from(&metadata)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if now == self.stat {
            return Ok(None);
        }
        Self::read(path, algo).await.map(Some)
    }

    /// `create_snapshot`: read `packed-refs` at `path`, which may not exist.
    #[maybe_async::maybe_async]
    pub async fn read(path: &Path, algo: HashAlgo) -> io::Result<Self> {
        match fs::read_with_metadata(path).await {
            Ok((metadata, data)) => {
                let stat = Some(Stat::from(&metadata));
                Ok(Self {
                    stat,
                    ..Self::parse(data, algo)?
                })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    fn parse(data: Vec<u8>, algo: HashAlgo) -> io::Result<Self> {
        let mut records: Vec<Record> = Vec::new();
        let mut traits = Vec::new();
        let mut start = 0;
        for line in data.split_inclusive(|&byte| byte == b'\n') {
            let range = start..start + line.len();
            start = range.end;
            let text = line.strip_suffix(b"\n").ok_or_else(|| invalid(line))?;
            if range.start == 0 && text.starts_with(b"#") {
                let words = text.strip_prefix(HEADER).ok_or_else(|| invalid(line))?;
                let has = |name: &&str| words.split(|&b| b == b' ').any(|w| w == name.as_bytes());
                traits = ["peeled", "fully-peeled"].into_iter().filter(has).collect();
            } else if let Some(hex) = text.strip_prefix(b"^") {
                let record = records.last_mut().filter(|record| record.peeled.is_none());
                let record = record.ok_or_else(|| invalid(line))?;
                let (oid, rest) = parse_oid(algo, hex).ok_or_else(|| invalid(line))?;
                if !rest.is_empty() {
                    return Err(invalid(line));
                }
                record.peeled = Some(oid);
                record.lines.end = range.end;
            } else {
                let (oid, rest) = parse_oid(algo, text).ok_or_else(|| invalid(line))?;
                if !rest.first().is_some_and(|&byte| is_space(byte)) {
                    return Err(invalid(line));
                }
                records.push(Record {
                    oid,
                    peeled: None,
                    name: range.start + algo.hexsz() + 1..range.end - 1,
                    lines: range,
                });
            }
        }
        if !records.is_sorted_by_key(|record| &data[record.name.clone()]) {
            records.sort_by(|a, b| data[a.name.clone()].cmp(&data[b.name.clone()]));
        }
        Ok(Self {
            stat: None,
            data,
            records,
            traits,
        })
    }

    pub fn name(&self, record: &Record) -> &[u8] {
        &self.data[record.name.clone()]
    }

    /// `packed_read_raw_ref`.
    pub fn find(&self, name: &[u8]) -> Option<&Record> {
        self.with_prefix(name)
            .next()
            .filter(|record| self.name(record) == name)
    }

    /// The refs whose names start with `prefix`.
    pub fn with_prefix(&self, prefix: &[u8]) -> impl Iterator<Item = &Record> {
        let first = self
            .records
            .partition_point(|record| self.name(record) < prefix);
        self.records[first..]
            .iter()
            .take_while(move |record| self.name(record).starts_with(prefix))
    }

    /// `write_with_updates`: the file without some of the refs. The other
    /// lines are kept as they are, and so is what the header says about
    /// peeled tags.
    pub fn without(&self, deleted: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        for word in self.traits.iter().chain(&["sorted"]) {
            out.push(b' ');
            out.extend(word.as_bytes());
        }
        out.extend(b" \n");
        let kept = self
            .records
            .iter()
            .filter(|record| !deleted(self.name(record)));
        out.extend(kept.flat_map(|record| &self.data[record.lines.clone()]));
        out
    }
}

fn invalid(line: &[u8]) -> io::Error {
    let line = &line[..line.len().min(80)];
    let message = format!("unexpected line '{}'", line.escape_ascii());
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::Packed;
    use crate::hash::HashAlgo;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn parse(text: &str) -> Option<Packed> {
        Packed::parse(text.into(), HashAlgo::Sha1).ok()
    }

    #[test]
    fn unsorted_files_are_sorted() {
        let text = format!("# pack-refs with: peeled \n{A} refs/tags/b\n^{B}\n{B} refs/tags/a\n");
        let packed = parse(&text).unwrap();
        let names: Vec<_> = packed
            .with_prefix(b"refs/")
            .map(|r| packed.name(r))
            .collect();
        assert_eq!(names, [b"refs/tags/a", b"refs/tags/b"]);
        let tag = packed.find(b"refs/tags/b").unwrap();
        assert_eq!(tag.oid.to_string(), A);
        assert_eq!(tag.peeled.unwrap().to_string(), B);
        assert!(packed.find(b"refs/tags").is_none());
        let kept = packed.without(|name| name == b"refs/tags/a");
        let expected = format!("# pack-refs with: peeled sorted \n{A} refs/tags/b\n^{B}\n");
        assert_eq!(kept, expected.as_bytes());
    }

    #[test]
    fn damaged_files_are_errors() {
        assert!(parse("").is_some());
        for text in [
            format!("{A} refs/heads/a"),
            format!("{A}refs/heads/a\n"),
            format!("{} refs/heads/a\n", &A[1..]),
            format!("^{A}\n"),
            format!("{A} refs/tags/a\n^{B} \n"),
            format!("{A} refs/tags/a\n^{B}\n^{B}\n"),
            "# something else\n".to_owned(),
            "\n".to_owned(),
        ] {
            assert!(parse(&text).is_none(), "{text:?}");
        }
    }
}
