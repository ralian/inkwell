//! `inkwell::repository::Repository`: staging files and writing trees
//! without `git`, which then has to agree with the result. Each test runs
//! blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test repository
//! cargo test -p inkwell-vcs --test repository --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::io::ErrorKind;
use std::os::unix::fs::{PermissionsExt, symlink};

use common::repo::Repo;
use inkwell::cache_tree::WriteTreeOptions;
use inkwell::hash::HashAlgo;
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::odb::{ObjectStore, ObjectType};
use inkwell::read_cache::*;
use inkwell::repository::Repository;

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> Repository {
    let config = IndexConfig::default();
    Repository::open(&git.path(".git"), &git.path(""), git.hash_algo(), config)
        .await
        .unwrap()
}

#[maybe_async::maybe_async]
async fn read(repo: &Repository) -> IndexState {
    let options = ReadOptions::default();
    IndexState::read(repo.hash_algo(), repo.index_file(), &options)
        .await
        .unwrap()
}

/// Stage files under the lock and write the tree and the index.
#[maybe_async::maybe_async]
async fn stage(repo: &Repository, names: &[&str]) -> String {
    let lock = hold_locked_index(repo).await.unwrap();
    let mut index = read(repo).await;
    for name in names {
        let options = AddFileOptions::default();
        let added = index.add_file(repo, name.as_bytes(), &options).await;
        assert_eq!(added.unwrap(), AddOutcome::Added, "{name}");
    }
    let options = WriteTreeOptions::default();
    let tree = index.write_tree(repo, &options, None).await.unwrap();
    let options = WriteOptions::default();
    index.write_locked(repo, lock, &options).await.unwrap();
    tree.to_string()
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn staged_files_match_git() {
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        let git = Repo::new("repository-stage", algo);
        let repo = open(&git).await;
        git.write("a", b"");
        git.write("dir/crlf", b"one\r\ntwo\r\n");
        git.write("dir/sub/run", b"#!/bin/sh\n");
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(git.path("dir/sub/run"), mode).unwrap();
        symlink("dir/crlf", git.path("link")).unwrap();

        let tree = stage(&repo, &["link", "dir/sub/run", "a", "dir/crlf"]).await;
        let listed = git.git(&["ls-files", "-s"]);
        assert_eq!(git.git(&["write-tree"]), tree);
        assert_eq!(git.git(&["diff-files"]), "");
        assert_eq!(git.git(&["ls-files", "--others"]), "");
        git.git(&["fsck", "--strict"]);
        assert!(!git.path(".git/index.lock").exists());
        std::fs::remove_file(git.path(".git/index")).unwrap();
        git.git(&["add", "."]);
        assert_eq!(git.git(&["ls-files", "-s"]), listed);

        // On top of a commit whose objects are packed.
        git.git(&["commit", "-q", "-m", "first"]);
        git.git(&["repack", "-adq"]);
        git.write("dir/crlf", b"changed\n");
        git.write("new", b"new\n");
        let tree = stage(&repo, &["dir/crlf", "new"]).await;
        assert_eq!(git.git(&["write-tree"]), tree);
        let status = git.git(&["status", "--porcelain"]);
        assert_eq!(status, "M  dir/crlf\nA  new");
        git.git(&["commit", "-q", "-m", "second"]);
        git.git(&["fsck", "--strict"]);
        assert_eq!(git.git(&["status", "--porcelain"]), "");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn refresh_compares_contents() {
    let git = Repo::new("repository-refresh", HashAlgo::Sha1);
    let repo = open(&git).await;
    git.write("same", b"same");
    git.write("other", b"1234");
    stage(&repo, &["same", "other"]).await;
    git.age("same");
    git.write("other", b"4321");
    git.age("other");
    let mut index = read(&repo).await;
    let options = RefreshOptions::default();
    let issues = index.refresh(&repo, &options, |_| true).await;
    let lines: Vec<_> = issues.iter().map(|issue| issue.message(false)).collect();
    assert_eq!(lines, [b"other: needs update"]);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn attributes_are_refused() {
    let git = Repo::new("repository-attributes", HashAlgo::Sha1);
    let repo = open(&git).await;
    git.write("a/b/file", b"text\r\n");
    git.write("c/file", b"text\r\n");
    git.write("a/.gitattributes", b"* text\n");
    let options = AddFileOptions::default();
    let mut index = IndexState::new(HashAlgo::Sha1);
    let error = index.add_file(&repo, b"a/b/file", &options).await;
    let error = error.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.to_string().contains("a/.gitattributes"), "{error}");
    index.add_file(&repo, b"c/file", &options).await.unwrap();

    for name in [".gitattributes", ".git/info/attributes"] {
        git.write(name, b"* text\n");
        let mut index = IndexState::new(HashAlgo::Sha1);
        let error = index.add_file(&repo, b"c/file", &options).await;
        assert_eq!(error.unwrap_err().kind(), ErrorKind::Unsupported);
        std::fs::remove_file(git.path(name)).unwrap();
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn submodules_are_refused() {
    let git = Repo::new("repository-submodule", HashAlgo::Sha1);
    let repo = open(&git).await;
    git.write("plain/file", b"");
    git.write("sub/file", b"");
    git.git(&["init", "-q", "sub"]);
    git.git(&["-C", "sub", "add", "."]);
    git.git(&["-C", "sub", "commit", "-q", "-m", "one"]);
    let options = AddFileOptions::default();
    let mut index = IndexState::new(HashAlgo::Sha1);
    let plain = index.add_file(&repo, b"plain", &options).await;
    assert_eq!(plain.unwrap_err().kind(), ErrorKind::NotFound);
    let sub = index.add_file(&repo, b"sub", &options).await;
    assert_eq!(sub.unwrap_err().kind(), ErrorKind::Unsupported);

    // One that git staged must not pass for unchanged after it moves.
    git.git(&["-c", "advice.addEmbeddedRepo=false", "add", "sub"]);
    git.git(&["-C", "sub", "commit", "-q", "--allow-empty", "-m", "two"]);
    let mut index = read(&repo).await;
    let sub = index.add_file(&repo, b"sub", &options).await;
    assert_eq!(sub.unwrap_err().kind(), ErrorKind::Unsupported);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn opening_and_locking() {
    let git = Repo::new("repository-open", HashAlgo::Sha1);
    let repo = open(&git).await;
    let index = read(&repo).await;
    assert!(index.is_unborn());
    git.write(".git/index.lock", b"");
    let held = hold_locked_index(&repo).await;
    assert!(held.unwrap_err().is_held());

    let oid = repo.write_object(ObjectType::Blob, b"x").await.unwrap();
    let exists = repo.has_object(&oid).await.unwrap();
    assert!(exists);
    let object = repo.read_object(&oid).await.unwrap();
    assert_eq!(object, Some((ObjectType::Blob, b"x".to_vec())));

    let config = IndexConfig::default();
    for (dir, tree) in [("missing", ""), (".git", "missing")] {
        let (dir, tree) = (git.path(dir), git.path(tree));
        let result = Repository::open(&dir, &tree, HashAlgo::Sha1, config).await;
        assert_eq!(result.err().unwrap().kind(), ErrorKind::NotFound);
    }
}
