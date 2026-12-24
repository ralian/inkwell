//! `inkwell::dir` against the installed `git ls-files --others` and
//! `git add -n`. Each test runs blocking under `sync` and on tokio under
//! `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test dir
//! cargo test -p inkwell-vcs --test dir --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{PermissionsExt, symlink};

use common::repo::Repo;
use inkwell::dir::{Excludes, Untracked, find_untracked};
use inkwell::hash::HashAlgo;
use inkwell::lockfile::LockRepository;
use inkwell::pathspec::{GlobalMagic, Pathspec, Seen};
use inkwell::read_cache::{IndexState, ReadOptions};
use inkwell::setup::{Discovered, SetupEnv};

const FILES: [&str; 22] = [
    "a",
    "a.o",
    "b/a",
    "b/a.o",
    "b/c/a",
    "b/c/a.o",
    "b/c/d/x.c",
    "b.c",
    "build/a",
    "build/out/a",
    "doc/a.txt",
    "doc/b/a.txt",
    "doc/b/c/a.txt",
    "foo/bar",
    "foo/bar.d/x",
    "#hash",
    "!bang",
    "space ",
    "x[1]",
    "back\\slash",
    "deep/build/a",
    "B/A",
];

/// The contents of a `.gitignore`.
const PATTERNS: [&str; 62] = [
    "",
    "a",
    "/a",
    "a/",
    "*.o",
    "/*.o",
    "b",
    "b/",
    "/b",
    "b/a",
    "/b/a",
    "b/*",
    "b/**",
    "**/a",
    "**/c",
    "**/c/",
    "b/**/a",
    "b/*/a",
    "*",
    "/*",
    "*/",
    "*\n!a",
    "*\n!*/\n!*.o",
    "*.o\n!b/a.o",
    "b\n!b/a",
    "b/*\n!b/c",
    "build",
    "/build",
    "build/\n",
    "build/out",
    "doc/*.txt",
    "doc/**/*.txt",
    "doc/**/",
    "**",
    "**/",
    "/**",
    "foo/bar",
    "bar",
    "bar*",
    "foo/bar*",
    "foo/bar/",
    "?",
    "[ab]",
    "[!a]",
    "[ab].o",
    "b?c",
    "\\#hash",
    "#hash",
    "\\!bang",
    "!bang",
    "space ",
    "space\\ ",
    "space\\  ",
    "x[1]",
    "x\\[1\\]",
    "back\\\\slash",
    "a\r\nb.c\r\n",
    "\u{feff}a",
    "/",
    "!",
    "  a",
    "a\0b",
];

const SPECS: [&[&str]; 26] = [
    &[],
    &["."],
    &["a"],
    &["b"],
    &["b/"],
    &["b/c"],
    &["b/c/d/x.c"],
    &["b/c", "b/a"],
    &["*.o"],
    &["b/*.o"],
    &["build"],
    &["build/a"],
    &["build/out/a", "a"],
    &["missing"],
    &["missing/a"],
    &["a/b"],
    &[":(icase)B"],
    &[":(glob)*"],
    &[":(glob)**/a"],
    &["b", ":!b/c"],
    &[":!*.o"],
    &["nested"],
    &["nested/"],
    &["nested/x"],
    &["neste*"],
    &["doc/b/c", "doc/b/a.txt"],
];

/// A repository with [`FILES`], none of them in the index.
fn repo(name: &str) -> Repo {
    let git = Repo::new(name, HashAlgo::Sha1);
    for file in FILES {
        git.write(file, b"");
    }
    git
}

#[maybe_async::maybe_async]
async fn try_ours(
    git: &Repo,
    dir: &str,
    specs: &[&str],
    ignore: bool,
) -> io::Result<(Untracked, Vec<String>)> {
    let env = [("HOME", git.path("")), ("GIT_CONFIG_NOSYSTEM", "1".into())];
    let var = |name: &str| {
        let found = env.iter().find(|(key, _)| *key == name);
        found.map(|(_, value)| OsString::from(value))
    };
    let env = SetupEnv::from_vars(var).unwrap();
    let found = Discovered::find(&git.path(dir), &env).await.unwrap();
    let repo = found.open().await.unwrap();
    let options = ReadOptions::default();
    let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options).await;
    let index = index.unwrap();
    let excludes = Excludes::from_config(&found.config, &env.config).await;
    let excludes = excludes.unwrap();
    let (prefix, worktree) = (found.prefix.unwrap(), found.worktree.unwrap());
    let global = GlobalMagic::default();
    let pathspec = Pathspec::parse(specs, &prefix, &worktree, global).await;
    let pathspec = pathspec.unwrap();
    let mut seen = Seen::default();
    let excludes = ignore.then_some(&excludes);
    let untracked = find_untracked(&repo, &index, &pathspec, excludes, &mut seen).await;
    let unmatched = pathspec.unmatched(&seen).map(text).collect();
    Ok((untracked?, unmatched))
}

#[maybe_async::maybe_async]
async fn ours(git: &Repo, dir: &str, specs: &[&str], ignore: bool) -> (Untracked, Vec<String>) {
    try_ours(git, dir, specs, ignore).await.unwrap()
}

fn text(path: &[u8]) -> String {
    String::from_utf8(path.to_vec()).unwrap()
}

/// The untracked files that git finds. If there are only exclusions,
/// `git ls-files` starts in the current directory, but `git add` at the top.
fn theirs(git: &Repo, dir: &str, specs: &[&str], ignore: bool) -> Vec<String> {
    let start = ["-C", if dir.is_empty() { "." } else { dir }];
    let args = ["ls-files", "-z", "--others", "--full-name"];
    let exclude: &[&str] = if ignore { &["--exclude-standard"] } else { &[] };
    let only_excludes = specs.iter().all(|spec| spec.starts_with(":!"));
    let top: &[&str] = if only_excludes { &[":/"] } else { &[] };
    let files = git.git(&[&start, &args[..], exclude, &["--"], top, specs].concat());
    files.split_terminator('\0').map(str::to_owned).collect()
}

/// The files that `git add` refuses because they are ignored.
fn their_ignored(git: &Repo, dir: &str, specs: &[&str]) -> Vec<String> {
    let start = [
        "-C",
        if dir.is_empty() { "." } else { dir },
        "add",
        "-n",
        "--",
    ];
    let output = git.try_git(&[&start, specs].concat(), b"");
    let stderr = String::from_utf8(output.stderr).unwrap();
    let lines = stderr
        .lines()
        .skip_while(|line| !line.starts_with("The following paths"));
    let lines = lines.skip(1).take_while(|line| !line.starts_with("hint:"));
    lines.map(str::to_owned).collect()
}

#[maybe_async::maybe_async]
async fn compare(git: &Repo, dir: &str, specs: &[&str]) {
    for ignore in [true, false] {
        let (untracked, _) = ours(git, dir, specs, ignore).await;
        let paths: Vec<_> = untracked.paths.iter().map(|path| text(path)).collect();
        let theirs = theirs(git, dir, specs, ignore);
        assert_eq!(paths, theirs, "{specs:?} in '{dir}', ignore: {ignore}");
        assert!(untracked.problems.is_empty(), "{:?}", untracked.problems);
    }
}

/// Compare what is ignored although a pathspec names it.
#[maybe_async::maybe_async]
async fn compare_ignored(git: &Repo, dir: &str, specs: &[&str]) {
    let (untracked, unmatched) = ours(git, dir, specs, true).await;
    let ignored: Vec<_> = untracked.ignored.iter().map(|path| text(path)).collect();
    let theirs = their_ignored(git, dir, specs);
    // Git stops before it lists these if another pathspec matches nothing.
    if unmatched
        .iter()
        .all(|spec| git.path(dir).join(spec).exists())
    {
        assert_eq!(ignored, theirs, "{specs:?} in '{dir}'");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn patterns_match_git() {
    let git = repo("dir-patterns");
    for patterns in PATTERNS {
        git.write(".gitignore", patterns.as_bytes());
        let (untracked, _) = ours(&git, "", &[], true).await;
        let paths: Vec<_> = untracked.paths.iter().map(|path| text(path)).collect();
        assert_eq!(paths, theirs(&git, "", &[], true), "{patterns:?}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn every_ignore_file_counts() {
    let git = repo("dir-files");
    git.write(".gitignore", b"*.o\nbuild/\n/doc/b\n");
    git.write("b/.gitignore", b"!a.o\nc/d\n/a\n");
    git.write("b/c/.gitignore", b"*\n!.gitignore\n");
    git.write("deep/.gitignore", b"!build/\n");
    compare(&git, "", &[]).await;
    git.write(".git/info/exclude", b"!build/\nfoo\nB\n");
    compare(&git, "", &[]).await;
    git.write(".config/git/ignore", b"b.c\n!foo\n.config\n");
    compare(&git, "", &[]).await;
    git.write(".gitconfig", b"[core]\nexcludesFile = other\n");
    compare(&git, "", &[]).await;
    git.write("other", b"other\nx*\n");
    compare(&git, "", &[]).await;
    compare(&git, "b/", &["."]).await;
    git.write(".gitconfig", b"[core]\nexcludesFile = b\n");
    let failed = git.try_git(&["ls-files", "-o", "--exclude-standard"], b"");
    assert!(!failed.status.success());
    let result = try_ours(&git, "", &[], true).await;
    assert!(result.is_err());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn pathspecs_limit_the_walk() {
    let git = repo("dir-pathspecs");
    git.write("nested/x", b"");
    git.git(&["init", "-q", "nested"]);
    git.write("nested/deeper/y", b"");
    git.write(".gitignore", b"*.o\nbuild\n/b/c/d\nx*\n");
    let all_files = ["a", "b/c/a", "deep/build/a", "nested"];
    for tracked in [false, true] {
        if tracked {
            // Files in an ignored directory can be in the index.
            git.git(&["add", "-f", "b/c/a", "build/out/a", "foo/bar"]);
        }
        for dir in ["", "b/", "b/c/"] {
            for specs in SPECS {
                compare(&git, dir, specs).await;
                // Git also complains about what is excluded.
                if !specs.iter().any(|spec| spec.starts_with(":!")) {
                    compare_ignored(&git, dir, specs).await;
                }
            }
        }
        compare_ignored(&git, "", &all_files).await;
    }
    let (untracked, _) = ours(&git, "", &["deep/build/a"], true).await;
    assert_eq!(untracked.ignored, [b"deep/build"]);
    let (untracked, _) = ours(&git, "", &[".", ":!a.o"], true).await;
    assert!(untracked.ignored.is_empty());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn unmatched_pathspecs_are_left_unmarked() {
    let git = repo("dir-seen");
    let (_, unmatched) = ours(&git, "b/", &["c", "*.o", "missing", "../foo/x*"], true).await;
    assert_eq!(unmatched, ["missing", "../foo/x*"]);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn special_files_are_treated_as_by_git() {
    let git = repo("dir-special");
    // Links are files, even if they lead to directories.
    symlink("b", git.path("link")).unwrap();
    symlink("nowhere", git.path("dangling")).unwrap();
    git.write(".gitignore", b"link/\n");
    drop(std::os::unix::net::UnixListener::bind(git.path("socket")).unwrap());
    std::fs::create_dir_all(git.path("empty/dir")).unwrap();
    git.write("fake/.git", b"not a repository");
    git.write("fake/x", b"");
    git.write("bare/HEAD", b"ref: refs/heads/main\n");
    // Repositories, one with a file named `.git`, and one in the index.
    git.git(&["init", "-q", "--separate-git-dir", ".git/other", "separate"]);
    git.write("separate/x", b"");
    let commit = format!("160000,{},module", "1".repeat(40));
    git.git(&["update-index", "--add", "--cacheinfo", &commit]);
    git.write("module/x", b"");
    // An unmerged file is in the index too.
    let blob = git.git(&["hash-object", "-w", "a"]);
    let entry = format!("100644 {blob} 2\tb.c\n");
    git.git_stdin(&["update-index", "--index-info"], entry.as_bytes());
    for specs in [
        &[][..],
        &["link"],
        &["link/a"],
        &["fake"],
        &["separate"],
        &["module"],
        &["module/x"],
        &["socket"],
    ] {
        compare(&git, "", specs).await;
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn sparse_ignore_files_come_from_the_index() {
    let git = repo("dir-sparse");
    git.write("b/.gitignore", b"a\n");
    git.git(&["add", "b/.gitignore"]);
    git.git(&["update-index", "--skip-worktree", "b/.gitignore"]);
    std::fs::remove_file(git.path("b/.gitignore")).unwrap();
    compare(&git, "", &["b"]).await;
    let (untracked, _) = ours(&git, "", &["b"], true).await;
    assert!(!untracked.paths.contains(&b"b/a".to_vec()));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn problems_are_reported() {
    let git = repo("dir-problems");
    symlink("a", git.path("b/.gitignore")).unwrap();
    git.write("a", b"*\n");
    let locked = git.path("foo");
    let set_mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&locked, mode).unwrap();
    };
    set_mode(0o000);
    let is_root = std::fs::read_dir(&locked).is_ok();
    let (untracked, _) = ours(&git, "", &[], true).await;
    let theirs = theirs(&git, "", &[], true);
    set_mode(0o755);
    let paths: Vec<_> = untracked.paths.iter().map(|path| text(path)).collect();
    assert_eq!(paths, theirs);
    let mut problems = untracked.problems;
    problems.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(problems[0].0.ends_with("b/.gitignore"), "{problems:?}");
    if !is_root {
        assert!(
            problems
                .iter()
                .any(|(_, error)| error.kind() == ErrorKind::PermissionDenied)
        );
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn what_is_not_ported_is_refused() {
    let git = Repo::new("dir-refused", HashAlgo::Sha1);
    git.write("in/a", b"");
    git.write("out/a", b"");
    git.git(&["add", "."]);
    git.git(&["commit", "-q", "-m", "files"]);
    git.git(&["sparse-checkout", "set", "--cone", "--sparse-index", "in"]);
    compare(&git, "", &[]).await;
    git.write("out/new", b"");
    let error = try_ours(&git, "", &[], true).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    // It does not matter if the pathspec leads elsewhere.
    git.write("in/new", b"");
    let (untracked, _) = ours(&git, "", &["in"], true).await;
    assert_eq!(untracked.paths, [b"in/new"]);
    git.git(&["config", "core.ignoreCase", "true"]);
    let error = try_ours(&git, "", &["in"], true).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}
