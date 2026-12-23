//! Loose objects, one zlib-compressed file each, from `object-file.c` and
//! `odb/source-loose.c`.

use std::io;
use std::path::{Path, PathBuf};

use super::{Object, ObjectType, OidPrefix, corrupt, inflate_exact, object_header};
use crate::hash::{HashAlgo, ObjectId};
use crate::tempfile::{SharedRepository, TempFile, fs};
use crate::zlib::{Deflater, Flush, Format, Inflater, Status};

/// `MAX_HEADER_LEN`, with the terminating NUL.
const MAX_HEADER_LEN: usize = 32;
/// `zlib_compression_level` for loose objects: `Z_BEST_SPEED`.
const COMPRESSION_LEVEL: i32 = 1;

/// `odb_loose_path`: `xx/yyyy...` in `objects_dir`.
pub(super) fn path(objects_dir: &Path, oid: &ObjectId) -> PathBuf {
    let hex = oid.to_string();
    let (dir, file) = hex.split_at(2);
    objects_dir.join(dir).join(file)
}

/// Whether the object has a file, without looking inside.
#[maybe_async::maybe_async]
pub(super) async fn exists(objects_dir: &Path, oid: &ObjectId) -> io::Result<bool> {
    match fs::symlink_metadata(&path(objects_dir, oid)).await {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// `for_each_file_in_obj_subdir`: the IDs of the files in one of the 256
/// directories.
#[maybe_async::maybe_async]
async fn in_shard(objects_dir: &Path, algo: HashAlgo, shard: u8) -> io::Result<Vec<ObjectId>> {
    let shard = format!("{shard:02x}");
    let names = match fs::file_names(&objects_dir.join(&shard)).await {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let oids = names.iter().filter_map(|name| {
        let hex = format!("{shard}{}", name.to_str()?);
        let prefix = OidPrefix::parse(algo, hex.as_bytes())?;
        (prefix.len() == algo.hexsz()).then_some(*prefix.first())
    });
    Ok(oids.collect())
}

/// The objects that start with `prefix`, in any order.
#[maybe_async::maybe_async]
pub(super) async fn with_prefix(
    objects_dir: &Path,
    algo: HashAlgo,
    prefix: &OidPrefix,
) -> io::Result<Vec<ObjectId>> {
    let first = prefix.first().as_bytes()[0];
    let shards = match prefix.len() {
        0 => 0..=0xff,
        1 => first..=first | 0x0f,
        _ => first..=first,
    };
    let mut found = Vec::new();
    for shard in shards {
        found.extend(in_shard(objects_dir, algo, shard).await?);
    }
    found.retain(|oid| prefix.matches(oid));
    Ok(found)
}

/// `odb_source_loose_count_objects`, approximately: look at one directory
/// and assume that the others are like it.
#[maybe_async::maybe_async]
pub(super) async fn approximate_count(objects_dir: &Path, algo: HashAlgo) -> io::Result<usize> {
    const SHARDS: usize = 256;
    Ok(in_shard(objects_dir, algo, 0x17).await?.len() * SHARDS)
}

/// Read an object, or `None` if it has no file.
#[maybe_async::maybe_async]
pub(super) async fn read(objects_dir: &Path, oid: &ObjectId) -> io::Result<Option<Object>> {
    let path = path(objects_dir, oid);
    let file = match fs::read(&path).await {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    decode(&file).map(Some).map_err(|e| {
        corrupt(format!(
            "loose object {oid} (stored in {}) is corrupt: {e}",
            path.display()
        ))
    })
}

/// `unpack_loose_header` and `unpack_loose_rest`.
fn decode(file: &[u8]) -> io::Result<Object> {
    let mut inflater = Inflater::new(Format::Zlib);
    let mut start = [0; MAX_HEADER_LEN];
    let progress = inflater
        .inflate(file, &mut start, Flush::None)
        .map_err(corrupt)?;
    let start = &start[..progress.produced];
    let (kind, size, header_len) =
        parse_header(start).ok_or_else(|| corrupt("invalid object header"))?;
    let body = start[header_len..].to_vec();
    match inflate_exact(&mut inflater, &file[progress.consumed..], body, size)? {
        (data, []) => Ok((kind, data)),
        _ => Err(corrupt("garbage after the compressed data")),
    }
}

/// `parse_loose_header`: the type, the size and the header's own length.
fn parse_header(start: &[u8]) -> Option<(ObjectType, usize, usize)> {
    let end = start.iter().position(|&b| b == 0)?;
    let space = start[..end].iter().position(|&b| b == b' ')?;
    let digits = &start[space + 1..end];
    let canonical = digits == b"0" || !digits.starts_with(b"0");
    let size = std::str::from_utf8(digits)
        .ok()
        .filter(|_| canonical && digits.iter().all(u8::is_ascii_digit))?
        .parse()
        .ok()?;
    Some((ObjectType::from_name(&start[..space])?, size, end + 1))
}

/// `write_loose_object`: store an object whose ID is already known.
#[maybe_async::maybe_async]
pub(super) async fn write(
    objects_dir: &Path,
    oid: &ObjectId,
    kind: ObjectType,
    data: &[u8],
) -> io::Result<()> {
    let compressed = encode(kind, data)?;
    let path = path(objects_dir, oid);
    let mut file = create_temporary(path.parent().unwrap_or(objects_dir)).await?;
    if let Some(file) = file.file() {
        fs::write_all(file, &compressed).await?;
    }
    file.persist_new(&path).await
}

/// `create_tmpfile`: a temporary file in `dir`, which is created if needed.
#[maybe_async::maybe_async]
async fn create_temporary(dir: &Path) -> io::Result<TempFile> {
    const PREFIX: &str = "tmp_obj_";
    const MODE: u32 = 0o444;
    let shared = SharedRepository::Umask;
    match TempFile::create_unique(dir, PREFIX, MODE, shared).await {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match fs::create_dir(dir).await {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
            TempFile::create_unique(dir, PREFIX, MODE, shared).await
        }
        result => result,
    }
}

fn encode(kind: ObjectType, data: &[u8]) -> io::Result<Vec<u8>> {
    let header = object_header(kind, data);
    let mut deflater = Deflater::new(Format::Zlib, COMPRESSION_LEVEL)
        .ok_or_else(|| io::Error::other("invalid compression level"))?;
    let mut out = vec![0; deflater.bound(header.len() + data.len())];
    let start = deflater
        .deflate(header.as_bytes(), &mut out, Flush::None)
        .map_err(io::Error::other)?;
    let rest = deflater
        .deflate(data, &mut out[start.produced..], Flush::Finish)
        .map_err(io::Error::other)?;
    if start.consumed != header.len() || rest.status != Status::StreamEnd {
        return Err(io::Error::other("unable to deflate new object"));
    }
    out.truncate(start.produced + rest.produced);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{ObjectType, decode, encode, parse_header};

    #[test]
    fn headers_are_parsed_strictly() {
        let blob = |size, len| Some((ObjectType::Blob, size, len));
        assert_eq!(parse_header(b"blob 0\0"), blob(0, 7));
        assert_eq!(parse_header(b"blob 120\0rest"), blob(120, 9));
        let bad: [&[u8]; 9] = [
            b"",
            b"blob 1",
            b"blob\0",
            b"blob \0",
            b"blob 01\0",
            b"blob +1\0",
            b"blob 1 \0",
            b"blub 1\0",
            b"blob 99999999999999999999\0",
        ];
        for header in bad {
            assert_eq!(parse_header(header), None, "{header:?}");
        }
    }

    #[test]
    fn every_truncation_and_extension_is_an_error() {
        for data in [
            vec![],
            vec![7; 10],
            (0..=255).cycle().take(200_000).collect(),
        ] {
            let file = encode(ObjectType::Blob, &data).unwrap();
            assert_eq!(decode(&file).unwrap(), (ObjectType::Blob, data));
            for len in (0..file.len()).rev().take(300) {
                assert!(decode(&file[..len]).is_err(), "{len}");
            }
            assert!(decode(&[&file[..], b"x"].concat()).is_err());
        }
    }
}
