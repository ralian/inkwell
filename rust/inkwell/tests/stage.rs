//! `inkwell::stage` against `git diff-files` and `git reset`. Each test runs
//! blocking under `sync` and on tokio under `async`. The tests of `ink stage`
//! cover more.

mod common;

use common::repo::Repo;
use inkwell::hash::HashAlgo;
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::pathspec::{GlobalMagic, Pathspec, Seen};
use inkwell::read_cache::{IndexConfig, IndexState, ReadOptions, WriteOptions};
use inkwell::refs::FileRefOptions;
use inkwell::repository::Repository;
use inkwell::stage::{FileChange, changed_files, reset_to_tree};

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn files_are_staged_and_unstaged() {
    let git = Repo::new("stage", HashAlgo::Sha1);
    for file in ["a", "b", "dir/c", "dir/d"] {
        git.write(file, b"one");
    }
    git.git(&["add", "."]);
    git.git(&["commit", "-q", "-m", "files"]);
    let tree = git.git(&["rev-parse", "HEAD^{tree}"]);
    let tree = git.oid(tree.trim_end());
    git.write("a", b"other");
    git.write("dir/c", b"other");
    std::fs::remove_file(git.path("dir/d")).unwrap();

    let (config, refs) = (IndexConfig::default(), FileRefOptions::default());
    let (git_dir, top) = (git.path(".git"), git.path(""));
    let repo = Repository::open(&git_dir, &top, HashAlgo::Sha1, config, refs).await;
    let repo = repo.unwrap();
    let options = ReadOptions::default();
    let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options).await;
    let mut index = index.unwrap();
    let pathspec = Pathspec::parse(&["dir"], b"", &top, GlobalMagic::default()).await;
    let pathspec = pathspec.unwrap();
    let changes = changed_files(&repo, &index, &pathspec).await.unwrap();
    let modified = FileChange::Modified(b"dir/c".to_vec());
    assert_eq!(changes, [modified, FileChange::Deleted(b"dir/d".to_vec())]);

    git.git(&["add", "-A"]);
    for (tree, expected) in [(Some(&tree), "M  a\n M dir/c\n D dir/d\n"), (None, "")] {
        let lock = hold_locked_index(&repo).await.unwrap();
        index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options)
            .await
            .unwrap();
        let mut seen = Seen::default();
        let reset = reset_to_tree(&repo, &mut index, tree, &pathspec, &mut seen).await;
        reset.unwrap();
        assert_eq!(pathspec.unmatched(&seen).count(), 0);
        let write = WriteOptions::default();
        index.write_locked(&repo, lock, &write).await.unwrap();
        if tree.is_some() {
            // The helper may trim the output.
            let status = git.git(&["status", "--porcelain"]);
            assert_eq!(status.trim_end(), expected.trim_end());
        } else {
            assert_eq!(git.git(&["ls-files", "dir"]), expected);
        }
    }
}
