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
use inkwell::stage::{FileChange, changed_files, reset_to_tree, staged_changes};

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

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn staged_changes_are_what_git_lists() {
    let git = Repo::new("staged-changes", HashAlgo::Sha1);
    for file in ["a", "dir/b", "dir/c", "link", "mode", "same", "tree"] {
        git.write(file, file.as_bytes());
    }
    git.git(&["add", "."]);
    git.git(&["commit", "-q", "-m", "files"]);
    let tree = git.git(&["rev-parse", "HEAD^{tree}"]);
    let tree = git.oid(tree.trim_end());
    git.write("a", b"other");
    git.write("dir/new", b"new");
    for file in ["dir/b", "tree"] {
        std::fs::remove_file(git.path(file)).unwrap();
    }
    git.write("tree/file", b"new");
    git.git(&["add", "-A"]);
    git.git(&["update-index", "--chmod=+x", "mode"]);
    let blob = git.git(&["rev-parse", ":link"]);
    let link = format!("120000,{},link", blob.trim_end());
    git.git(&["update-index", "--cacheinfo", &link]);

    let (config, refs) = (IndexConfig::default(), FileRefOptions::default());
    let (git_dir, top) = (git.path(".git"), git.path(""));
    let repo = Repository::open(&git_dir, &top, HashAlgo::Sha1, config, refs).await;
    let repo = repo.unwrap();
    let options = ReadOptions::default();
    for specs in [&[][..], &["dir"], &["tree"]] {
        let pathspec = Pathspec::parse(specs, b"", &top, GlobalMagic::default()).await;
        let pathspec = pathspec.unwrap();
        for (tree, name) in [
            (Some(&tree), "HEAD"),
            (None, "4b825dc642cb6eb9a060e54bf8d69288fbee4904"),
        ] {
            let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options).await;
            let changes = staged_changes(&repo, &index.unwrap(), tree, &pathspec).await;
            let lines = changes
                .unwrap()
                .iter()
                .map(|change| change.line(true))
                .collect::<Vec<_>>();
            let ours = String::from_utf8(lines.join(&b'\n')).unwrap();
            let args = [
                "diff",
                "--cached",
                "--name-status",
                "--no-renames",
                name,
                "--",
            ];
            assert_eq!(ours, git.git(&[&args, specs].concat()), "{specs:?} {name}");
        }
    }

    // Git does not list these, but resetting changes them.
    git.git(&["reset", "-q", "--hard"]);
    git.write("later", b"new");
    git.git(&["add", "-N", "later"]);
    let blob = git.git(&["rev-parse", ":a"]);
    let stages = [1, 2, 3].map(|stage| format!("100644 {blob} {stage}\ta\n"));
    git.git(&["rm", "-q", "--cached", "a"]);
    git.git_stdin(
        &["update-index", "--index-info"],
        stages.concat().as_bytes(),
    );
    let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options).await;
    let everything = Pathspec::default();
    let changes = staged_changes(&repo, &index.unwrap(), Some(&tree), &everything).await;
    let changes = changes.unwrap();
    let lines: Vec<_> = changes.iter().map(|change| change.line(true)).collect();
    assert_eq!(lines, [&b"M\ta"[..], b"A\tlater"]);
}
