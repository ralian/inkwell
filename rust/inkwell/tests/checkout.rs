//! Changing trees against `git read-tree -m -u` and `git switch`. Each test runs
//! blocking under `sync` and on tokio under `async`.
#![cfg(unix)]

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use common::Rng;
use common::repo::Repo;
use inkwell::checkout::{
    CheckoutError, FileProblem, LocalChanges, Obstacle, ProblemKind, TreeSwitch,
};
use inkwell::commit_reach::only_reachable_from;
use inkwell::dir::Excludes;
use inkwell::hash::{HashAlgo, ObjectId};
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::read_cache::{IndexState, ReadOptions, RefreshOptions, WriteOptions};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> Repository {
    let home = git.path("").into_os_string();
    let var = |name: &str| match name {
        "HOME" => Some(home.clone()),
        "GIT_CONFIG_NOSYSTEM" | "GIT_ATTR_NOSYSTEM" => Some(OsString::from("1")),
        _ => None,
    };
    let env = SetupEnv::from_vars(var).unwrap();
    let found = Discovered::find(&git.path(""), &env).await.unwrap();
    found.open().await.unwrap()
}

/// Change the index and the files from one tree to another.
#[maybe_async::maybe_async]
async fn switch(
    git: &Repo,
    [old, new]: [ObjectId; 2],
    local_changes: LocalChanges,
) -> Result<Vec<FileProblem>, CheckoutError> {
    let repo = open(git).await;
    let lock = hold_locked_index(&repo).await.unwrap();
    let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &ReadOptions::default()).await;
    let mut index = index.unwrap();
    let options = RefreshOptions::default();
    index.refresh(&repo, &options, |_| true).await;
    let change = TreeSwitch {
        old: Some(old),
        new: Some(new),
        local_changes,
        excludes: &Excludes::default(),
        keep_dir: b"",
        ref_name: Some(b"refs/heads/other"),
        commit: Some(old),
    };
    let problems = change.apply(&repo, &mut index).await?;
    let options = WriteOptions::default();
    index.write_locked(&repo, lock, &options).await.unwrap();
    Ok(problems)
}

fn oid(git: &Repo, name: &str) -> ObjectId {
    let hex = git.git(&["rev-parse", name]);
    git.oid(hex.trim_end())
}

/// Everything in the work tree. Directories have no contents.
fn files(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in dir.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with(".git") {
                continue;
            }
            let is_dir = path.is_dir();
            found.insert(
                path.clone(),
                (!is_dir).then(|| std::fs::read(&path).unwrap()),
            );
            dirs.extend(is_dir.then_some(path));
        }
    }
    found
}

/// Empty the work tree.
fn clear(root: &Path) {
    for entry in root.read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !path.ends_with(".git") {
            std::fs::remove_dir_all(path).unwrap();
        } else if path.is_file() {
            std::fs::remove_file(path).unwrap();
        }
    }
}

/// These get in each other's way as files and directories.
const PATHS: [&str; 8] = ["a", "a-b", "a/a", "a/b/c", "a/b/d", "b", "b/a", "c"];

/// Write a file, in place of everything that is in its way.
fn force_write(git: &Repo, name: &str, data: &str) {
    let path = git.path(name);
    let above = path.ancestors().skip(1);
    for dir in above.take_while(|dir| *dir != git.path("")) {
        if dir.is_file() {
            std::fs::remove_file(dir).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(&path);
    git.write(name, data.as_bytes());
}

fn remove(git: &Repo, name: &str) {
    let path = git.path(name);
    let _ = std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir_all(&path));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn random_trees_merge_as_in_git() {
    let git = Repo::new("checkout-random", HashAlgo::Sha1);
    let root = git.path("");
    let mut rng = Rng::new(0x51f7_c4e2);
    let mut outcomes = [0; 3];
    for case in 0..100 {
        let trees = [0, 1].map(|_| {
            clear(&root);
            for _ in 0..4 {
                force_write(&git, PATHS[rng.below(8)], &format!("{}\n", rng.below(2)));
            }
            git.git(&["add", "-A"]);
            git.git(&["write-tree"]).trim_end().to_owned()
        });
        // The same local changes for both programs.
        let changes: Vec<_> = (0..rng.below(3))
            .map(|_| (rng.below(4), PATHS[rng.below(8)], rng.below(3)))
            .collect();
        let prepare = || {
            clear(&root);
            git.git(&["read-tree", "--reset", &trees[0]]);
            git.git(&["checkout-index", "-qfa"]);
            for (kind, path, data) in &changes {
                match kind {
                    0 => remove(&git, path),
                    _ => force_write(&git, path, &format!("{data}\n")),
                }
                if *kind == 1 {
                    git.git(&["add", "-A"]);
                }
            }
            git.try_git(&["update-index", "-q", "--refresh"], b"");
        };
        let state = || (files(&root), git.git(&["ls-files", "-s"]));

        prepare();
        let theirs = git.try_git(&["read-tree", "-m", "-u", &trees[0], &trees[1]], b"");
        let their_state = state();
        prepare();
        let before = state();
        let oids = [oid(&git, &trees[0]), oid(&git, &trees[1])];
        let ours = switch(&git, oids, LocalChanges::Keep).await;
        let context = format!("{case}: {trees:?} {changes:?} {ours:?} {theirs:?}");
        match ours {
            Ok(problems) => {
                assert!(theirs.status.success() && problems.is_empty(), "{context}");
                assert_eq!(state(), their_state, "{context}");
                let changed = git.git(&["diff-files", "--name-only"]);
                git.git(&["update-index", "-q", "--refresh", "--ignore-missing"]);
                assert_eq!(
                    changed,
                    git.git(&["diff-files", "--name-only"]),
                    "{context}"
                );
                outcomes[0] += 1;
            }
            Err(CheckoutError::Rejected(rejected)) => {
                assert_eq!(state(), before, "{context}");
                outcomes[1] += 1;
                if theirs.status.success() {
                    // Git drops what was staged there.
                    let kinds: Vec<_> = rejected.keys().collect();
                    assert_eq!(kinds, [&Obstacle::StagedChanges], "{context}");
                    outcomes[2] += 1;
                }
            }
            Err(_) => panic!("{context}"),
        }
    }
    assert!(outcomes[0] > 25 && outcomes[1] > 15, "{outcomes:?}");
    assert!(outcomes[2] < 20, "{outcomes:?}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn random_trees_are_reset() {
    let git = Repo::new("checkout-reset", HashAlgo::Sha1);
    let root = git.path("");
    let mut rng = Rng::new(0x2c9a_7731);
    for case in 0..60 {
        let tree = |rng: &mut Rng| {
            for _ in 0..4 {
                force_write(&git, PATHS[rng.below(8)], &format!("{}\n", rng.below(2)));
            }
        };
        clear(&root);
        tree(&mut rng);
        git.git(&["add", "-A"]);
        let wanted = git.git(&["write-tree"]);
        let expected = files(&root);
        tree(&mut rng);
        git.git(&["add", "-A"]);
        tree(&mut rng);

        let oid = oid(&git, wanted.trim_end());
        let problems = switch(&git, [oid, oid], LocalChanges::DiscardAll).await;
        // A directory in place of a file is not removed as one, as in git.
        let mut kinds = problems.unwrap().into_iter().map(|problem| problem.kind);
        assert!(kinds.all(|kind| kind == ProblemKind::NotRemoved), "{case}");
        assert_eq!(git.git(&["write-tree"]), wanted, "{case}");
        assert_eq!(git.git(&["diff-files", "--name-only"]), "", "{case}");
        git.git(&["clean", "-qfd"]);
        assert_eq!(files(&root), expected, "{case}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn processes_smudge_as_in_git() {
    let git = Repo::new("checkout-process", HashAlgo::Sha1);
    let names = ["big", "die", "empty", "error", "late-error", "n o", "z"];
    git.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
    git.git(&["branch", "-M", "main"]);
    git.git(&["switch", "-q", "-c", "other"]);
    for name in names {
        git.write(name, format!("Text of {name}\n").as_bytes());
    }
    git.write("big", "aB\n".repeat(100_000).as_bytes());
    git.write("empty", b"");
    git.git(&["add", "."]);
    git.git(&["commit", "-q", "-m", "files"]);
    git.git(&["switch", "-q", "main"]);

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/filter.py");
    let command = format!("python3 '{}' .git/log smudge", script.display());
    git.git(&["config", "filter.x.process", &command]);
    git.write(".git/info/attributes", b"* filter=x\n");
    let take_log = || {
        let log = std::fs::read_to_string(git.path(".git/log")).unwrap();
        std::fs::remove_file(git.path(".git/log")).unwrap();
        log
    };
    git.git(&["switch", "-q", "other"]);
    let (their_files, their_log) = (files(&git.path("")), take_log());
    assert!(
        their_log.contains(" ref=refs/heads/other treeish="),
        "{their_log}"
    );
    git.git(&["switch", "-qf", "main"]);
    let _ = std::fs::remove_file(git.path(".git/log"));

    // The commit is given as the old tree, too.
    let oids = [oid(&git, "main^{tree}"), oid(&git, "other^{tree}")];
    let problems = switch(&git, oids, LocalChanges::Keep).await.unwrap();
    let kinds: Vec<_> = problems.iter().map(|problem| problem.kind).collect();
    assert_eq!(kinds, [ProblemKind::NotFiltered; 3], "{problems:?}");
    assert_eq!(files(&git.path("")), their_files);
    let commit = git.git(&["rev-parse", "other"]);
    let tree = git.git(&["rev-parse", "main^{tree}"]);
    let ours = take_log().replace(tree.trim_end(), commit.trim_end());
    assert_eq!(ours, their_log);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn commits_are_limited_as_in_git() {
    let git = Repo::new("checkout-limit", HashAlgo::Sha1);
    let mut rng = Rng::new(0x77aa_1234);
    let tree = git.git(&["write-tree"]).trim_end().to_owned();
    let mut commits: Vec<String> = Vec::new();
    for n in 0..40 {
        let mut args = vec!["commit-tree".to_owned(), "-m".into(), n.to_string()];
        for _ in 0..rng.below(3) {
            if let Some(len) = commits.len().checked_sub(1) {
                let parent = commits[len - rng.below(len.min(5) + 1)].clone();
                if !args.contains(&parent) {
                    args.extend(["-p".to_owned(), parent]);
                }
            }
        }
        args.push(tree.clone());
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        commits.push(git.git(&args).trim_end().to_owned());
    }
    let repo = open(&git).await;
    let parse = |hex: &str| git.oid(hex);
    for _ in 0..60 {
        let tip = &commits[rng.below(40)];
        let others: Vec<_> = (0..rng.below(4)).map(|_| &commits[rng.below(40)]).collect();
        let excluded: Vec<_> = others.iter().map(|other| format!("^{other}")).collect();
        let excluded = excluded.iter().map(String::as_str);
        let args: Vec<_> = ["rev-list", tip].into_iter().chain(excluded).collect();
        let others: Vec<_> = others.into_iter().map(|other| parse(other)).collect();
        let shallow = Default::default();
        let found = only_reachable_from(repo.objects(), &shallow, &parse(tip), &others).await;
        let found: Vec<_> = found.unwrap().iter().map(ToString::to_string).collect();
        let theirs = git.git(&args);
        assert_eq!(found, theirs.lines().collect::<Vec<_>>(), "{args:?}");
    }
}
