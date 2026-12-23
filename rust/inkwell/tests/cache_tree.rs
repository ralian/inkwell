//! `inkwell::cache_tree` against `git write-tree` and the `TREE` extension
//! that the installed `git` writes. Each test runs blocking under `sync`
//! and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test cache_tree
//! cargo test -p inkwell-vcs --test cache_tree --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use common::repo::Repo;
use inkwell::cache_tree::*;
use inkwell::hash::HashAlgo;
use inkwell::odb::ObjectStore;
use inkwell::read_cache::*;
use inkwell::verify_path::PathProtection;

#[maybe_async::maybe_async]
async fn read(repo: &Repo) -> IndexState {
    IndexState::read(repo.hash_algo(), repo.index_path(), &ReadOptions::default())
        .await
        .unwrap()
}

fn repo_with(name: &str, algo: HashAlgo, files: &[&str]) -> Repo {
    let repo = Repo::new(name, algo);
    for file in files {
        repo.write(file, file.as_bytes());
        repo.age(file);
    }
    repo.git(&["add", "."]);
    repo
}

const FILES: [&str; 9] = [
    "a",
    "a-b",
    "bb/x",
    "bb/y/z",
    "bb/y.c",
    "c/1/2/3",
    "c/1/4",
    "long-name/f",
    "z",
];

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn trees_and_extension_match_git() {
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        let repo = repo_with("trees", algo, &FILES);
        let mut index = read(&repo).await;
        assert!(index.cache_tree().is_none());
        let options = WriteTreeOptions::default();
        let tree = index.write_tree(&repo, &options, None).await.unwrap();
        let sub = index.write_tree(&repo, &options, Some(b"c/1/")).await;
        repo.git(&["fsck", "--strict"]);

        assert_eq!(repo.git(&["write-tree"]), tree.to_string());
        let sub_tree = repo.git(&["rev-parse", &format!("{tree}:c/1")]);
        assert_eq!(sub.unwrap().to_string(), sub_tree);
        let theirs = read(&repo).await;
        assert_eq!(index.cache_tree(), theirs.cache_tree());
        assert_eq!(theirs.verify_cache_tree(&repo), Ok(()));

        let cache_tree = theirs.cache_tree().unwrap();
        assert_eq!(cache_tree.entry_count(), Some(FILES.len() as u32));
        let bytes = cache_tree.to_bytes();
        assert_eq!(CacheTree::parse(algo, &bytes).as_ref(), Some(cache_tree));
        assert!((0..bytes.len()).all(|len| CacheTree::parse(algo, &bytes[..len]).is_none()));

        let missing = index.write_tree(&repo, &options, Some(b"nope")).await;
        assert!(matches!(missing, Err(WriteTreeError::Prefix(_))));
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn changes_invalidate_only_the_directories_above() {
    let repo = repo_with("invalidate", HashAlgo::Sha1, &FILES);
    repo.git(&["write-tree"]);
    let mut index = read(&repo).await;
    repo.write("c/1/4", b"changed");
    index
        .add_file(&repo, b"c/1/4", &AddFileOptions::default())
        .await
        .unwrap();
    index.remove_path(b"long-name/f").unwrap();
    let tree = index.cache_tree().unwrap();
    let count = |path: &[u8]| tree.find(path).unwrap().entry_count();
    assert_eq!([&b""[..], b"c", b"c/1", b"long-name"].map(count), [None; 4]);
    assert_eq!(count(b"c/1/2"), Some(1));
    assert_eq!(count(b"bb"), Some(3));
    let valid = index.cache_tree_fully_valid(&repo).await.unwrap();
    assert!(!valid);

    // Git reads the partly valid tree and finishes it to the same result.
    let lock = inkwell::lockfile::hold_locked_index(&repo).await.unwrap();
    index
        .write_locked(&repo, lock, &WriteOptions::default())
        .await
        .unwrap();
    let options = WriteTreeOptions::default();
    let tree = index.write_tree(&repo, &options, None).await.unwrap();
    assert_eq!(repo.git(&["write-tree"]), tree.to_string());
    let reread = read(&repo).await;
    assert_eq!(reread.cache_tree(), index.cache_tree());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn intent_to_add_entries_are_left_out() {
    let repo = repo_with("intent", HashAlgo::Sha1, &["a", "d/e"]);
    repo.write("d/new", b"");
    repo.write("only/new", b"");
    repo.git(&["add", "-N", "."]);
    let mut index = read(&repo).await;
    let options = WriteTreeOptions::default();
    let tree = index.write_tree(&repo, &options, None).await.unwrap();
    assert_eq!(repo.git(&["write-tree"]), tree.to_string());
    let listed = repo.git(&["ls-tree", "-r", "--name-only", &tree.to_string()]);
    assert_eq!(listed, "a\nd/e");
    assert_eq!(index.cache_tree().unwrap().entry_count(), None);
    // The IDs of invalid nodes are not stored, so compare what is.
    let reread = read(&repo).await;
    let bytes = |index: &IndexState| index.cache_tree().unwrap().to_bytes();
    assert_eq!(bytes(&reread), bytes(&index));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn dry_run_and_repair_store_nothing() {
    let repo = repo_with("modes", HashAlgo::Sha1, &FILES);
    let options = |mode| WriteTreeOptions {
        mode,
        ..WriteTreeOptions::default()
    };
    let mut index = read(&repo).await;
    let mut dry_run = options(WriteTreeMode::DryRun);
    let strict = index.clone().write_tree(&repo, &dry_run, None).await;
    assert!(matches!(strict, Err(WriteTreeError::InvalidObject { .. })));
    dry_run.missing_ok = true;
    let dry = index.clone().write_tree(&repo, &dry_run, None).await;
    let dry = dry.unwrap();
    let stored = repo.has_object(&dry).await.unwrap();
    assert!(!stored);
    let repair = options(WriteTreeMode::Repair);
    let repaired = index.update_cache_tree(&repo, &repair).await;
    assert!(repaired.is_err());

    assert_eq!(repo.git(&["write-tree"]), dry.to_string());
    index.update_cache_tree(&repo, &repair).await.unwrap();
    assert_eq!(index.cache_tree().unwrap().oid(), Some(&dry));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn priming_from_a_tree_equals_writing_it() {
    let repo = repo_with("prime", HashAlgo::Sha1, &FILES);
    let tree = repo.oid(&repo.git(&["write-tree"]));
    let written = read(&repo).await;
    let mut index = written.clone();
    index.prime_cache_tree(&repo, &tree).await.unwrap();
    assert_eq!(index.cache_tree(), written.cache_tree());

    let sub = written.cache_tree().unwrap().find(b"c/1").unwrap();
    let oid = sub.oid().unwrap();
    let root = index.cache_tree().unwrap();
    assert_eq!(root.matches_traversal(b"c", b"1", oid), Some(2));
    assert_eq!(root.matches_traversal(b"c", b"1", &tree), None);
    assert_eq!(root.matches_traversal(b"", b"nope", oid), None);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn sparse_directories_are_leaves() {
    let repo = repo_with("sparse", HashAlgo::Sha1, &FILES);
    repo.git(&["commit", "-qm", "all"]);
    repo.git(&["sparse-checkout", "set", "--cone", "--sparse-index", "bb"]);
    let mut index = read(&repo).await;
    assert!(index.is_sparse());
    let sparse: Vec<_> = index
        .entries()
        .iter()
        .filter(|ce| ce.is_sparse_dir())
        .collect();
    assert_eq!(sparse.len(), 2);
    assert!(index.sparse_dir_of(b"c/1/4").is_some());
    assert_eq!(index.verify_cache_tree(&repo), Ok(()));
    let head = repo.git(&["rev-parse", "HEAD^{tree}"]);
    let options = WriteTreeOptions {
        ignore_cache_tree: true,
        ..WriteTreeOptions::default()
    };
    let tree = index.write_tree(&repo, &options, None).await.unwrap();
    assert_eq!(tree.to_string(), head);
    let written = index.cache_tree().cloned();
    index.prime_cache_tree(&repo, &tree).await.unwrap();
    assert_eq!(index.cache_tree(), written.as_ref());
    assert!(index.remove_path(b"c/1/4").is_err());

    let before = std::fs::read(repo.index_path()).unwrap();
    let mut index = read(&repo).await;
    let lock = inkwell::lockfile::hold_locked_index(&repo).await.unwrap();
    index
        .write_locked(&repo, lock, &WriteOptions::default())
        .await
        .unwrap();
    assert!(before == std::fs::read(repo.index_path()).unwrap());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn write_index_as_tree_saves_the_cache_tree() {
    let repo = repo_with("save", HashAlgo::Sha1, &FILES);
    let path = repo.index_path();
    let options = WriteTreeOptions::default();
    {
        let _held = inkwell::lockfile::hold_locked_index(&repo).await.unwrap();
        write_index_as_tree(&repo, path, &options, None)
            .await
            .unwrap();
        let unchanged = read(&repo).await;
        assert!(unchanged.cache_tree().is_none());
    }
    let tree = write_index_as_tree(&repo, path, &options, None)
        .await
        .unwrap();
    let saved = read(&repo).await;
    assert_eq!(saved.cache_tree().unwrap().oid(), Some(&tree));
    assert!(!repo.path(".git/index.lock").exists());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn bad_indexes_give_gits_messages() {
    let repo = Repo::new("bad", HashAlgo::Sha1);
    repo.write("f", b"f");
    repo.git(&["add", "f"]);
    let blob = repo.oid(&repo.git(&["rev-parse", ":f"]));
    let missing = repo.oid(&"12".repeat(20));
    let protect = PathProtection::default();
    let options = AddOptions {
        ok_to_add: true,
        skip_df_check: true,
        ..AddOptions::default()
    };
    let cases: [&[(&str, u32, _)]; 4] = [
        &[("u", 1, blob), ("u", 2, blob)],
        &[("d", 0, blob), ("d/f", 0, blob)],
        &[("d", 0, blob), ("d-e", 0, blob), ("d/f", 0, blob)],
        &[("x/gone", 0, missing)],
    ];
    for entries in cases {
        std::fs::remove_file(repo.index_path()).unwrap();
        let mut index = read(&repo).await;
        for (name, stage, oid) in entries {
            let entry = CacheEntry::new(0o100644, *oid, name.as_bytes(), *stage, &protect);
            index.add_entry(entry.unwrap(), options, &protect).unwrap();
        }
        let lock = inkwell::lockfile::hold_locked_index(&repo).await.unwrap();
        index
            .write_locked(&repo, lock, &WriteOptions::default())
            .await
            .unwrap();
        let error = index
            .write_tree(&repo, &WriteTreeOptions::default(), None)
            .await
            .unwrap_err();
        let git = repo.try_git(&["write-tree"], b"");
        let ours = error.to_string();
        if entries.len() == 3 {
            // Git 2.53 misses this conflict; the sources in `git/` do not.
            assert_eq!(ours, "You have both d and d/f");
            continue;
        }
        let expected = String::from_utf8(git.stderr).unwrap();
        assert!(expected.contains(&ours), "{ours:?} is not in {expected:?}");
    }
}
