//! `inkwell::read_cache` against the installed `git`.
//!
//! Git and inkwell work on the same scratch repository: each reads index
//! files the other wrote, and the files must have the same bytes. Each test
//! runs blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test read_cache
//! cargo test -p inkwell-vcs --test read_cache --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use common::Rng;
use common::repo::Repo;
use inkwell::hash::HashAlgo;
use inkwell::lockfile::hold_locked_index;
use inkwell::odb::{ObjectType, hash_object};
use inkwell::read_cache::*;
use inkwell::statinfo::{S_IFLNK, S_IFREG};
use inkwell::verify_path::{PathForm, PathProtection, verify_path};

const ALGOS: [HashAlgo; 2] = [HashAlgo::Sha1, HashAlgo::Sha256];
const CHECKED: ReadOptions = ReadOptions {
    verify_checksum: true,
    verify_order: true,
};

#[maybe_async::maybe_async]
async fn read(repo: &Repo) -> IndexState {
    IndexState::read(
        inkwell::odb::ObjectStore::hash_algo(repo),
        repo.index_path(),
        &CHECKED,
    )
    .await
    .unwrap()
}

#[maybe_async::maybe_async]
async fn write(repo: &Repo, index: &mut IndexState) {
    let lock = hold_locked_index(repo).await.unwrap();
    index
        .write_locked(repo, lock, &WriteOptions::default())
        .await
        .unwrap();
}

/// `git ls-files --stage` from an index in memory.
fn stage_lines(index: &IndexState) -> String {
    let lines: Vec<_> = index
        .entries()
        .iter()
        .map(|ce| {
            let name = String::from_utf8_lossy(&ce.name);
            format!("{:06o} {} {}\t{name}", ce.mode, ce.oid, ce.stage())
        })
        .collect();
    lines.join("\n")
}

/// Files of many shapes: nested, long names, a symbolic link, executables,
/// skip-worktree, assume-unchanged and intent-to-add entries.
fn populate(repo: &Repo) {
    let mut rng = Rng::new(7);
    for i in 0..60 {
        let name = format!("d{}/e{}/file-{i}", rng.below(4), rng.below(3));
        repo.write(&name, format!("{i}\n").as_bytes());
        repo.age(&name);
    }
    let long = format!("{}/{}", "x".repeat(200), "y".repeat(200));
    let longest = std::iter::repeat_n("z".repeat(200), 21).collect::<Vec<_>>();
    for name in ["a", "a.b", "a-b/c", "run.sh", "skip", "assume", &long] {
        repo.write(name, name.as_bytes());
        repo.age(name);
    }
    use std::os::unix::fs::PermissionsExt;
    let executable = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(repo.path("run.sh"), executable).unwrap();
    std::os::unix::fs::symlink("a/target", repo.path("link")).unwrap();
    repo.git(&["add", "."]);
    // Longer than the 12-bit length field, and longer than PATH_MAX.
    let blob = repo.git(&["rev-parse", ":a"]);
    let info = format!("100644 {blob}\t{}\n", longest.join("/"));
    repo.git_stdin(&["update-index", "--index-info"], info.as_bytes());
    repo.git(&["update-index", "--skip-worktree", "skip"]);
    repo.git(&["update-index", "--assume-unchanged", "assume"]);
    repo.write("intent", b"later");
    repo.git(&["add", "-N", "intent"]);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn rewriting_an_index_gives_gits_bytes() {
    let settings: [&[(&str, &str)]; 5] = [
        &[],
        &[("index.skipHash", "true")],
        &[("index.threads", "3")],
        &[("index.threads", "4"), ("index.recordOffsetTable", "false")],
        &[("index.recordEndOfIndexEntries", "true")],
    ];
    for algo in ALGOS {
        for (i, setting) in settings.iter().enumerate() {
            let mut repo = Repo::new(&format!("bytes{i}"), algo);
            for (key, value) in *setting {
                repo.git(&["config", key, value]);
            }
            repo.config.skip_hash = i == 1;
            repo.config.threads = [None, None, Some(3), Some(4), None][i];
            repo.config.record_offset_table = (i == 3).then_some(false);
            repo.config.record_end_of_index_entries = (i == 4).then_some(true);
            populate(&repo);
            for version in ["4", "2"] {
                repo.git(&["update-index", "--index-version", version]);
                repo.git(&["write-tree"]);
                repo.git(&["update-index", "--force-write-index"]);
                let expected = std::fs::read(repo.index_path()).unwrap();
                let mut index = read(&repo).await;
                assert_eq!(
                    stage_lines(&index),
                    repo.git(&["-c", "core.quotePath=false", "ls-files", "--stage"])
                );
                assert_eq!(index.version(), Some(if version == "4" { 4 } else { 3 }));
                assert!(index.cache_tree().is_some());
                write(&repo, &mut index).await;
                let actual = std::fs::read(repo.index_path()).unwrap();
                assert!(actual == expected, "{algo:?} {setting:?} v{version}");
            }
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn adding_files_matches_git_add() {
    for algo in ALGOS {
        let repo = Repo::new("add", algo);
        for name in ["b", "a/x", "a/y", "a-z", "bin"] {
            repo.write(name, name.as_bytes());
            repo.age(name);
        }
        std::os::unix::fs::symlink("b", repo.path("link")).unwrap();
        repo.git(&[
            "init",
            "-q",
            "sub",
            &format!("--object-format={}", algo.name()),
        ]);
        repo.git(&["-C", "sub", "commit", "-q", "--allow-empty", "-m", "m"]);
        repo.write("intent", b"later");

        let mut index = read(&repo).await;
        assert!(index.is_unborn());
        for name in ["b", "a/x", "link", "a/y", "a-z", "bin", "sub/"] {
            let added = index
                .add_file(&repo, name.as_bytes(), &AddFileOptions::default())
                .await;
            assert_eq!(added.unwrap().outcome, AddOutcome::Added);
        }
        let intent = AddFileOptions {
            intent_to_add: true,
            ..AddFileOptions::default()
        };
        index.add_file(&repo, b"intent", &intent).await.unwrap();
        write(&repo, &mut index).await;
        let ours = std::fs::read(repo.index_path()).unwrap();
        repo.git(&["fsck", "--strict"]);
        assert_eq!(repo.git(&["diff", "--name-only"]), "intent");

        std::fs::remove_file(repo.index_path()).unwrap();
        repo.git(&["add", "a", "a-z", "b", "bin", "link", "sub"]);
        repo.git(&["add", "-N", "intent"]);
        let theirs = std::fs::read(repo.index_path()).unwrap();
        assert!(ours == theirs, "{algo:?}");

        let again = index
            .add_file(&repo, b"b", &AddFileOptions::default())
            .await;
        assert_eq!(again.unwrap().outcome, AddOutcome::Unchanged);
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn refresh_reports_and_updates_like_git() {
    let repo = Repo::new("refresh", HashAlgo::Sha1);
    for name in ["same", "touched", "edited", "gone", "typed", "dir/file"] {
        repo.write(name, name.as_bytes());
        repo.age(name);
    }
    repo.git(&["add", "."]);
    repo.write("intent", b"");
    repo.git(&["add", "-N", "intent"]);
    repo.write("touched", b"touched");
    repo.write("edited", b"other!");
    std::fs::remove_file(repo.path("gone")).unwrap();
    std::fs::remove_file(repo.path("typed")).unwrap();
    std::os::unix::fs::symlink("same", repo.path("typed")).unwrap();
    std::fs::rename(repo.path("dir"), repo.path("real")).unwrap();
    std::os::unix::fs::symlink("real", repo.path("dir")).unwrap();

    let mut index = read(&repo).await;
    let old = index.entries().to_vec();
    let issues = index
        .refresh(&repo, &RefreshOptions::default(), |_| true)
        .await;
    let messages: Vec<_> = issues
        .iter()
        .map(|issue| String::from_utf8(issue.message(false)).unwrap())
        .collect();
    let git = repo.try_git(&["update-index", "--refresh"], b"");
    let expected = String::from_utf8(git.stdout).unwrap();
    assert_eq!(messages, expected.lines().collect::<Vec<_>>());
    let kinds: Vec<_> = issues.iter().map(|issue| issue.kind).collect();
    use IssueKind::*;
    assert_eq!(kinds, [Deleted, Modified, Deleted, Added, TypeChanged]);

    let changed: Vec<_> = index
        .entries()
        .iter()
        .zip(&old)
        .filter(|(new, old)| new.stat != old.stat)
        .map(|(new, _)| new.name.as_slice())
        .collect();
    assert_eq!(changed, [b"touched"]);
    let theirs = read(&repo).await;
    let stats = |index: &IndexState| index.entries().iter().map(|ce| ce.stat).collect::<Vec<_>>();
    assert_eq!(stats(&index), stats(&theirs));
}

/// A file changed right after it was added, without changing its size or
/// time stamp, must not look clean, and writing the index must keep it so.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn racily_clean_entries_are_compared_and_smudged() {
    let repo = Repo::new("racy", HashAlgo::Sha1);
    repo.write("file", b"one");
    let mut index = read(&repo).await;
    index
        .add_file(&repo, b"file", &AddFileOptions::default())
        .await
        .unwrap();
    write(&repo, &mut index).await;
    let modified = std::fs::metadata(repo.path("file")).unwrap().modified();
    repo.write("file", b"two");
    let file = std::fs::File::options()
        .write(true)
        .open(repo.path("file"))
        .unwrap();
    file.set_modified(modified.unwrap()).unwrap();

    let mut index = read(&repo).await;
    assert!(index.has_racy_timestamp(&repo.config.stat));
    let issues = index
        .refresh(&repo, &RefreshOptions::default(), |_| true)
        .await;
    assert_eq!(issues.len(), 1);
    write(&repo, &mut index).await;
    let smudged = read(&repo).await;
    assert_eq!(smudged.entries()[0].stat.size, 0);
    assert_eq!(repo.git(&["diff", "--name-only"]), "file");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn opportunistic_updates_do_not_overwrite_others() {
    for skip_hash in [false, true] {
        let mut repo = Repo::new(&format!("able{skip_hash}"), HashAlgo::Sha1);
        repo.config.skip_hash = skip_hash;
        repo.git(&["config", "index.skipHash", &skip_hash.to_string()]);
        for name in ["a", "b"] {
            repo.write(name, b"");
            repo.age(name);
        }
        repo.git(&["add", "a"]);
        let mut index = read(&repo).await;
        let current = index.is_current(repo.index_path()).await;
        assert!(current);
        index.set_version(4).unwrap();
        index.lock_and_update_if_able(&repo).await.unwrap();
        let updated = read(&repo).await;
        assert_eq!(updated.version(), Some(4));

        repo.git(&["add", "b"]);
        let current = index.is_current(repo.index_path()).await;
        assert!(!current);
        index.set_version(2).unwrap();
        index.lock_and_update_if_able(&repo).await.unwrap();
        assert_eq!(repo.git(&["ls-files"]), "a\nb");
        assert!(!repo.path(".git/index.lock").exists());
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn unmerged_entries_round_trip_and_resolve() {
    let repo = Repo::new("unmerged", HashAlgo::Sha1);
    repo.write("f", b"base");
    repo.write("z", b"z");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "base"]);
    repo.git(&["checkout", "-qb", "other"]);
    repo.write("f", b"other");
    repo.git(&["commit", "-qam", "other"]);
    repo.git(&["checkout", "-q", "main"]);
    repo.write("f", b"main");
    repo.git(&["commit", "-qam", "main"]);
    assert!(!repo.try_git(&["merge", "other"], b"").status.success());

    let mut index = read(&repo).await;
    assert_eq!(stage_lines(&index), repo.git(&["ls-files", "--stage"]));
    assert!(index.is_unmerged());
    let ours = index.read_blob(&repo, b"f").await.unwrap();
    assert_eq!(ours.unwrap(), b"main");
    let issues = index
        .refresh(&repo, &RefreshOptions::default(), |_| true)
        .await;
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].message(true), b"U\tf");

    let mut squashed = index.clone();
    assert!(squashed.unmerged_to_stage0());
    assert_eq!(squashed.entries().len(), 2);
    assert!(squashed.entries()[0].oid.is_null());

    repo.write("f", b"resolved");
    index
        .add_file(&repo, b"f", &AddFileOptions::default())
        .await
        .unwrap();
    write(&repo, &mut index).await;
    assert_eq!(repo.git(&["diff", "--name-only"]), "");
    assert_eq!(repo.git(&["ls-files", "--unmerged"]), "");
}

/// Extensions of components that are not ported survive while they are
/// valid and are dropped when they no longer are.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn untracked_cache_is_kept_until_entries_move() {
    let repo = Repo::new("untracked", HashAlgo::Sha1);
    repo.write("a", b"a");
    repo.age("a");
    repo.git(&["add", "a"]);
    repo.write("b", b"b");
    repo.git(&["update-index", "--force-untracked-cache"]);
    repo.git(&["status"]);
    let has_cache = || {
        let data = std::fs::read(repo.index_path()).unwrap();
        data.windows(4).any(|w| w == b"UNTR")
    };
    assert!(has_cache());
    let mut index = read(&repo).await;
    write(&repo, &mut index).await;
    assert!(has_cache());
    index
        .add_file(&repo, b"b", &AddFileOptions::default())
        .await
        .unwrap();
    write(&repo, &mut index).await;
    assert!(!has_cache());
    assert_eq!(repo.git(&["status", "--short"]), "A  a\nA  b");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn split_and_corrupt_indexes_are_refused() {
    let repo = Repo::new("corrupt", HashAlgo::Sha1);
    populate(&repo);
    repo.git(&["update-index", "--index-version", "4"]);
    let data = std::fs::read(repo.index_path()).unwrap();
    let parse =
        |data: &[u8], options: ReadOptions| IndexState::parse(HashAlgo::Sha1, data, &options);
    assert!(parse(&data, CHECKED).is_ok());
    let mut rng = Rng::new(3);
    for _ in 0..2000 {
        let mut bad = data.clone();
        let at = rng.below(bad.len());
        bad[at] ^= 1 << rng.below(8);
        assert!(parse(&bad, CHECKED).is_err());
        // Without the checksum anything goes, except a panic.
        let _ = parse(&bad, ReadOptions::default());
        let _ = parse(&bad[..rng.below(bad.len())], ReadOptions::default());
    }
    repo.git(&["update-index", "--split-index"]);
    let error = IndexState::read(HashAlgo::Sha1, repo.index_path(), &CHECKED)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}

fn entry(name: &str, stage: u32) -> CacheEntry {
    let oid = hash_object(HashAlgo::Sha1, ObjectType::Blob, b"");
    let protect = PathProtection::default();
    CacheEntry::new(S_IFREG | 0o644, oid, name.as_bytes(), stage, &protect).unwrap()
}

fn index_of(names: &[(&str, u32)]) -> IndexState {
    let mut index = IndexState::new(HashAlgo::Sha1);
    let options = AddOptions {
        ok_to_add: true,
        ..AddOptions::default()
    };
    for (name, stage) in names {
        index
            .add_entry(entry(name, *stage), options, &PathProtection::default())
            .unwrap();
    }
    index
}

fn names(index: &IndexState) -> Vec<(&str, u32)> {
    index
        .entries()
        .iter()
        .map(|ce| (std::str::from_utf8(&ce.name).unwrap(), ce.stage()))
        .collect()
}

/// The example in `read-cache-ll.h`.
#[test]
fn name_pos_finds_entries_and_gaps() {
    let index = index_of(&[("f", 3), ("d", 0), ("f", 1), ("b", 0)]);
    let positions = ["a", "b", "c", "d", "e", "f", "g"].map(|name| index.name_pos(name.as_bytes()));
    let expected = [Err(0), Ok(0), Err(1), Ok(1), Err(2), Err(2), Err(4)];
    assert_eq!(positions, expected);
    assert!(index.name_is_other(b"e/"));
    assert!(!index.name_is_other(b"f"));
}

#[test]
fn add_entry_checks_conflicts() {
    let protect = PathProtection::default();
    let add = AddOptions {
        ok_to_add: true,
        ..AddOptions::default()
    };
    let replace = AddOptions {
        ok_to_replace: true,
        ..add
    };
    let mut index = index_of(&[
        ("a", 0),
        ("d-x", 0),
        ("d/e/f", 0),
        ("d/g", 0),
        ("u", 1),
        ("u", 2),
    ]);
    let conflict = |name: &str| Err(AddEntryError::FileDirectoryConflict(name.into()));
    assert_eq!(
        index.add_entry(entry("a/b", 0), add, &protect),
        conflict("a/b")
    );
    assert_eq!(index.add_entry(entry("d", 0), add, &protect), conflict("d"));
    assert_eq!(index.add_entry(entry("a/b", 1), add, &protect), Ok(()));
    assert_eq!(
        index.add_entry(entry("new", 0), AddOptions::default(), &protect),
        Err(AddEntryError::NotInIndex(b"new".to_vec()))
    );
    index.remove_path(b"a/b").unwrap();
    index.add_entry(entry("a/b", 0), replace, &protect).unwrap();
    index.add_entry(entry("d", 0), replace, &protect).unwrap();
    index
        .add_entry(entry("u", 0), AddOptions::default(), &protect)
        .unwrap();
    assert_eq!(names(&index), [("a/b", 0), ("d", 0), ("d-x", 0), ("u", 0)]);
}

#[test]
fn verify_path_matches_git() {
    let repo = Repo::new("paths", HashAlgo::Sha1);
    let blob = repo.git_stdin(&["hash-object", "-w", "--stdin"], b"x");
    let paths = [
        "a",
        "a/b",
        "/a",
        "a/",
        "a//b",
        ".",
        "..",
        "a/.",
        "a/..",
        "a/./b",
        "../a",
        "...",
        ".a",
        ".git",
        ".GIT",
        "a/.git/b",
        ".gitx",
        ".git ",
        ".git.",
        ".git . .",
        ".git::$DATA",
        ".git:x",
        "git~1",
        "GIT~1",
        "git~2",
        "git~1/x",
        "git~1.",
        "a\\.git",
        "a\\\\.git",
        "\\.git",
        "a/\\.git",
        "a\\git~1\\b",
        ".git\\x",
        ".g\u{200c}it",
        "\u{feff}.git",
        ".gi\u{206f}T/x",
        ".g\u{200b}it",
        ".gitmodules",
        ".GITMODULES",
        ".gitmodules ",
        ".gitmodules::$DATA",
        "a/.gitmodules",
        "gitmod~1",
        "GITMOD~4",
        "gitmod~5",
        "gi7eba~1",
        "gi7eb~12",
        "gi7d29~1",
        "g~123456",
        "~1234567",
        "gi7eba~0",
        "gi7eba~1 .",
        "a\\.gitmodules",
        ".gitmodules\u{200d}",
        ".gitmodulesx",
        "c:x",
    ];
    for hfs in [false, true] {
        for ntfs in [false, true] {
            let protect = PathProtection {
                hfs,
                ntfs,
                ..PathProtection::default()
            };
            let (hfs, ntfs) = (
                format!("core.protectHFS={hfs}"),
                format!("core.protectNTFS={ntfs}"),
            );
            for path in paths {
                for mode in [S_IFREG | 0o644, S_IFLNK] {
                    let info = format!("{mode:o},{blob},{path}");
                    std::fs::remove_file(repo.index_path()).ok();
                    let git = repo.try_git(
                        &[
                            "-c",
                            &hfs,
                            "-c",
                            &ntfs,
                            "update-index",
                            "--add",
                            "--cacheinfo",
                            &info,
                        ],
                        b"",
                    );
                    let ours = verify_path(path.as_bytes(), mode, &protect);
                    assert_eq!(
                        ours == Some(PathForm::Plain),
                        git.status.success(),
                        "{path:?} {mode:o} {protect:?}"
                    );
                }
            }
        }
    }
}
