//! `inkwell::odb::FileStore` against the installed `git`. Each test runs
//! blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test odb
//! cargo test -p inkwell-vcs --test odb --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use common::repo::Repo;
use inkwell::hash::{HashAlgo, ObjectId};
use inkwell::odb::{FileStore, ObjectStore, ObjectType};

const ALGOS: [HashAlgo; 2] = [HashAlgo::Sha1, HashAlgo::Sha256];

#[maybe_async::maybe_async]
async fn open(repo: &Repo) -> FileStore {
    FileStore::open(&repo.path(".git/objects"), repo.hash_algo())
        .await
        .unwrap()
}

/// A history whose blobs and trees delta well, and an annotated tag.
fn history(name: &str, algo: HashAlgo) -> Repo {
    let repo = Repo::new(name, algo);
    let mut text: Vec<String> = (0..3000).map(|n| format!("line {}\n", n * 7919)).collect();
    for n in 0..30 {
        text[n * 90] = format!("changed {n}\n");
        repo.write("file", text.concat().as_bytes());
        repo.write(&format!("dir/{n}"), &[n as u8]);
        repo.git(&["add", "."]);
        repo.git(&["commit", "-q", "-m", &format!("commit {n}")]);
    }
    repo.git(&["tag", "-a", "-m", "tag", "v1"]);
    repo
}

fn all_objects(repo: &Repo) -> Vec<ObjectId> {
    let format = "--batch-check=%(objectname)";
    repo.git(&["cat-file", "--batch-all-objects", format])
        .lines()
        .map(|hex| repo.oid(hex))
        .collect()
}

fn files(repo: &Repo, dir: &str, extension: &str) -> Vec<PathBuf> {
    std::fs::read_dir(repo.path(dir))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == extension))
        .collect()
}

fn pack_file(repo: &Repo, extension: &str) -> PathBuf {
    let found = files(repo, ".git/objects/pack", extension);
    assert_eq!(found.len(), 1);
    found[0].clone()
}

/// Replace a read-only file, as a new inode so that existing maps of it
/// stay valid.
fn replace(path: &Path, data: &[u8]) {
    std::fs::remove_file(path).unwrap();
    std::fs::write(path, data).unwrap();
}

/// Every object of the repository as git reads it, from one process.
fn git_objects(repo: &Repo) -> Vec<(ObjectId, ObjectType, Vec<u8>)> {
    let output = repo.try_git(&["cat-file", "--batch-all-objects", "--batch"], b"");
    assert!(output.status.success());
    let mut rest = output.stdout.as_slice();
    let mut objects = Vec::new();
    while !rest.is_empty() {
        let end = rest.iter().position(|&b| b == b'\n').unwrap();
        let header = std::str::from_utf8(&rest[..end]).unwrap();
        let [oid, kind, size] = header.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{header}");
        };
        let kind = ObjectType::from_name(kind.as_bytes()).unwrap();
        let (data, tail) = rest[end + 1..].split_at(size.parse().unwrap());
        objects.push((repo.oid(oid), kind, data.to_vec()));
        rest = &tail[1..];
    }
    objects
}

/// Every object git lists reads the same through `store`.
#[maybe_async::maybe_async]
async fn assert_reads_all(repo: &Repo, store: &FileStore) {
    let objects = git_objects(repo);
    assert!(objects.len() > 90);
    for (oid, kind, data) in objects {
        let exists = store.has_object(&oid).await.unwrap();
        assert!(exists, "{oid}");
        let object = store.read_object(&oid).await.unwrap();
        assert!(object == Some((kind, data)), "{oid}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn git_accepts_written_objects() {
    for algo in ALGOS {
        let repo = Repo::new("odb-write", algo);
        let store = open(&repo).await;
        let big: Vec<u8> = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
        for data in [&b""[..], b"a\0b", &big] {
            let oid = store.write_object(ObjectType::Blob, data).await.unwrap();
            let expected = Some((ObjectType::Blob, data.to_vec()));
            let result = repo.read_object(&oid).await.unwrap();
            assert_eq!(result, expected);
            let result = store.read_object(&oid).await.unwrap();
            assert_eq!(result, expected);
        }
        let tree = store.write_object(ObjectType::Tree, b"").await.unwrap();
        assert_eq!(repo.git(&["mktree"]), tree.to_string());
        repo.git(&["fsck", "--strict"]);
        assert_eq!(all_objects(&repo).len(), 4);
        let dir = format!(".git/objects/{}", &tree.to_string()[..2]);
        let left_over = std::fs::read_dir(repo.path(&dir))
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().len() != algo.hexsz() - 2)
            .count();
        assert_eq!(left_over, 0);
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn reads_loose_and_packed_objects() {
    for algo in ALGOS {
        let repo = history("odb-read", algo);
        let store = open(&repo).await;
        assert_reads_all(&repo, &store).await;
        // Offset and ID deltas, in both index versions. The open store
        // notices each repack.
        for (ofs, version) in [("true", "2"), ("false", "2"), ("true", "1"), ("false", "1")] {
            repo.git(&["config", "repack.useDeltaBaseOffset", ofs]);
            repo.git(&["config", "pack.indexVersion", version]);
            repo.git(&["repack", "-adfq", "--depth=50", "--window=50"]);
            let index = pack_file(&repo, "idx");
            let v2 = std::fs::read(&index).unwrap().starts_with(b"\xfftOc");
            assert_eq!(v2, version == "2");
            let stats = repo.git(&["verify-pack", "-v", index.to_str().unwrap()]);
            assert!(stats.contains("chain length = 5:"), "{stats}");
            assert_reads_all(&repo, &store).await;
            assert_reads_all(&repo, &open(&repo).await).await;
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn missing_objects() {
    let repo = Repo::new("odb-missing", HashAlgo::Sha1);
    let store = open(&repo).await;
    let missing = repo.oid(&"1".repeat(40));
    let result = store.has_object(&missing).await.unwrap();
    assert!(!result);
    let result = store.read_object(&missing).await.unwrap();
    assert_eq!(result, None);
    let other = HashAlgo::Sha256.null_oid();
    let error = store.has_object(&other).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    let nowhere = FileStore::open(&repo.path("nowhere"), HashAlgo::Sha1).await;
    assert_eq!(nowhere.err().unwrap().kind(), ErrorKind::NotFound);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn alternates_are_searched_recursively() {
    let algo = HashAlgo::Sha1;
    let far = history("odb-far", algo);
    far.git(&["repack", "-adq"]);
    let near = Repo::new("odb-near", algo);
    let repo = Repo::new("odb-alternates", algo);
    let store = open(&repo).await;

    let near_blob = near.write_object(ObjectType::Blob, b"near").await.unwrap();
    let far_objects = far.path(".git/objects");
    // A loop back to `repo`, a comment and a quoted path.
    let list = format!(
        "# comment\n{}\n\"{}\"\n",
        repo.path(".git/objects").display(),
        far_objects.display()
    );
    near.write(".git/objects/info/alternates", list.as_bytes());
    let name = near.path("").file_name().unwrap().to_owned();
    let relative = format!("../../../{}/.git/objects\n", name.to_str().unwrap());
    repo.write(".git/objects/info/alternates", relative.as_bytes());

    let result = store.has_object(&near_blob).await.unwrap();
    assert!(result);
    assert_reads_all(&far, &store).await;
    // Objects of an alternate are not written again.
    let written = store.write_object(ObjectType::Blob, b"near").await.unwrap();
    assert_eq!(written, near_blob);
    assert_eq!(repo.git(&["count-objects"]), "0 objects, 0 kilobytes");

    repo.write(".git/objects/info/alternates", b"/does/not/exist\n");
    let store = open(&repo).await;
    let error = store.has_object(&near_blob).await.unwrap_err();
    assert!(error.to_string().contains("/does/not/exist"), "{error}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn writing_a_stored_object_freshens_it() {
    let repo = Repo::new("odb-freshen", HashAlgo::Sha1);
    let store = open(&repo).await;
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
    let age = |path: &Path| {
        let file = std::fs::File::open(path).unwrap();
        file.set_modified(old).unwrap();
    };
    let modified = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();

    let oid = store.write_object(ObjectType::Blob, b"x").await.unwrap();
    let hex = oid.to_string();
    let loose = repo.path(&format!(".git/objects/{}/{}", &hex[..2], &hex[2..]));
    age(&loose);
    store.write_object(ObjectType::Blob, b"x").await.unwrap();
    assert!(modified(&loose) > old);

    repo.git_stdin(
        &["pack-objects", "-q", ".git/objects/pack/pack"],
        format!("{hex}\n").as_bytes(),
    );
    repo.git(&["prune-packed"]);
    let pack = pack_file(&repo, "pack");
    age(&pack);
    let result = store.has_object(&oid).await.unwrap();
    assert!(result);
    store.write_object(ObjectType::Blob, b"x").await.unwrap();
    assert!(modified(&pack) > old);
    assert!(!loose.exists());

    // The store still has the deleted pack open, but must write the object.
    std::fs::remove_file(pack_file(&repo, "idx")).unwrap();
    std::fs::remove_file(&pack).unwrap();
    store.write_object(ObjectType::Blob, b"x").await.unwrap();
    assert!(loose.exists());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn another_copy_replaces_a_damaged_one() {
    let repo = history("odb-copies", HashAlgo::Sha1);
    repo.git(&["repack", "-aq"]);
    let pack = pack_file(&repo, "pack");
    let mut data = std::fs::read(&pack).unwrap();
    let end = data.len() - 20;
    data[12..end].fill(0);
    replace(&pack, &data);
    let store = open(&repo).await;
    let oid = repo.oid(&repo.git(&["rev-parse", "HEAD"]));
    let object = store.read_object(&oid).await.unwrap();
    assert_eq!(object.unwrap().0, ObjectType::Commit);
}

/// No damage to a pack or an index may panic, and none may go unnoticed if
/// it makes an object unreadable.
#[maybe_async::maybe_async]
async fn assert_damage_is_an_error(name: &str, ofs: &str, version: &str) {
    let repo = history(name, HashAlgo::Sha1);
    repo.git(&["config", "repack.useDeltaBaseOffset", ofs]);
    repo.git(&["config", "pack.indexVersion", version]);
    repo.git(&["repack", "-adfq"]);
    repo.git(&["prune-packed"]);
    let oids = all_objects(&repo);
    for path in [pack_file(&repo, "pack"), pack_file(&repo, "idx")] {
        let good = std::fs::read(&path).unwrap();
        for len in [0, 1, 11, 500, good.len() / 2, good.len() - 1] {
            replace(&path, &good[..len]);
            let store = open(&repo).await;
            let result = store.read_object(&oids[0]).await;
            assert!(result.is_err(), "{len}");
            let result = store.has_object(&oids[0]).await;
            assert!(result.is_err(), "{len}");
        }
        for n in 0..60 {
            let mut bad = good.clone();
            bad[n * 7919 % good.len()] ^= 1 << (n % 8);
            replace(&path, &bad);
            let store = open(&repo).await;
            for oid in &oids {
                let _ = store.read_object(oid).await;
            }
        }
        replace(&path, &good);
    }
    assert_reads_all(&repo, &open(&repo).await).await;
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn damaged_offset_deltas_and_index_v2() {
    assert_damage_is_an_error("odb-damage-2", "true", "2").await;
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn damaged_id_deltas_and_index_v1() {
    assert_damage_is_an_error("odb-damage-1", "false", "1").await;
}

/// A pack written by hand, with its index.
fn write_pack(repo: &Repo, entries: &[(ObjectId, Vec<u8>)]) {
    let mut hash = inkwell::hash::HashCtx::new(HashAlgo::Sha1);
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend((entries.len() as u32).to_be_bytes());
    let mut index: Vec<(ObjectId, u32)> = Vec::new();
    for (oid, entry) in entries {
        index.push((*oid, pack.len() as u32));
        pack.extend(entry);
    }
    hash.update(&pack);
    let checksum = hash.finalize();
    pack.extend(checksum.as_bytes());
    index.sort();
    let mut idx = Vec::new();
    for byte in 0..=255 {
        let count = index.iter().filter(|(oid, _)| oid.hash[0] <= byte).count();
        idx.extend((count as u32).to_be_bytes());
    }
    for (oid, offset) in index {
        idx.extend(offset.to_be_bytes());
        idx.extend(oid.as_bytes());
    }
    idx.extend(checksum.as_bytes());
    idx.extend([0; 20]);
    repo.write(".git/objects/pack/pack-x.pack", &pack);
    repo.write(".git/objects/pack/pack-x.idx", &idx);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn delta_loops_and_false_sizes_are_errors() {
    use inkwell::varint::push_object_header;
    use inkwell::zlib::{Deflater, Flush, Format};

    let deflate = |data: &[u8]| {
        let mut deflater = Deflater::new(Format::Zlib, 1).unwrap();
        let mut out = vec![0; deflater.bound(data.len())];
        let done = deflater.deflate(data, &mut out, Flush::Finish).unwrap();
        out.truncate(done.produced);
        out
    };
    let entry = |kind, size, base: &[u8], data: &[u8]| {
        let mut out = Vec::new();
        push_object_header(&mut out, kind, size).unwrap();
        out.extend(base);
        out.extend(deflate(data));
        out
    };
    let repo = Repo::new("odb-loop", HashAlgo::Sha1);
    let [a, b, huge, short, delta] =
        ["1", "2", "3", "4", "5"].map(|digit| repo.oid(&digit.repeat(40)));
    // The last delta claims to make 2^63 bytes out of 5.
    let mut bomb = vec![5];
    bomb.extend([0x80; 9]);
    bomb.push(1);
    write_pack(
        &repo,
        &[
            (a, entry(7, 4, b.as_bytes(), &[1, 1, 1, b'x'])),
            (b, entry(7, 4, a.as_bytes(), &[1, 1, 1, b'x'])),
            (huge, entry(3, 1 << 50, &[], b"tiny")),
            (short, entry(3, 5, &[], b"right")),
            (delta, entry(7, bomb.len() as u64, short.as_bytes(), &bomb)),
        ],
    );
    let store = open(&repo).await;
    let good = store.read_object(&short).await.unwrap();
    assert_eq!(good, Some((ObjectType::Blob, b"right".to_vec())));
    for (oid, message) in [
        (a, "loop"),
        (b, "loop"),
        (huge, "shorter"),
        (delta, "delta"),
    ] {
        let error = store.read_object(&oid).await.unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
    }
}
