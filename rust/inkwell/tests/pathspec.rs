//! `inkwell::pathspec` against the installed `git ls-files`. Each test runs
//! blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test pathspec
//! cargo test -p inkwell-vcs --test pathspec --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::ffi::OsString;
use std::os::unix::fs::symlink;

use common::repo::Repo;
use inkwell::hash::HashAlgo;
use inkwell::pathspec::{GlobalMagic, MatchKind, Pathspec, PathspecError, Seen, Target};
use inkwell::read_cache::{IndexState, ReadOptions};

const FILES: [&str; 17] = [
    "README",
    "a",
    "ab",
    "dir/a",
    "dir/b.c",
    "dir/sub/a",
    "dir/sub/b.c",
    "dir/sub/deep/x.c",
    "Dir/A",
    "dirt",
    "main.c",
    "star*/a",
    "star*/b",
    "starry/a",
    "[x]",
    ":top",
    "back\\slash",
];

const SPECS: [&str; 62] = [
    ".",
    "./",
    "..",
    "../",
    "../..",
    "a",
    "a/",
    "./a",
    "dir",
    "dir/",
    "dir//sub/./a",
    "sub",
    "sub/",
    "../a",
    "../dir/sub",
    "../dirt",
    "sub/../a",
    "*",
    "*.c",
    "**/*.c",
    "dir/*",
    "dir/*.c",
    "d*/a",
    "di?",
    "dir/**",
    "dir/**/a",
    "[ad]",
    "[x]",
    "\\[x\\]",
    "star*",
    "star*/",
    "star\\*/a",
    "star*/a",
    "missing",
    "module",
    "module/",
    "module/x",
    "mod*",
    ":",
    "::a",
    ":/",
    ":/a",
    ":/dir/*.c",
    ":(top)a",
    ":(top)../a",
    ":(glob)*.c",
    ":(glob)**/*.c",
    ":(glob)dir/*",
    ":(glob)dir/**/a",
    ":(literal)star*",
    ":(literal)*.c",
    ":(icase)DIR/a",
    ":(icase)dir/A",
    ":(icase)*.C",
    ":(icase)A",
    ":(icase,glob)D*/A",
    ":(top,icase)dir",
    ":(,top,)a",
    ":(prefix:0)a",
    "back\\\\slash",
    "back\\slash",
    ":(literal)back\\slash",
];

const EXCLUDES: [&str; 8] = [
    ":!dir",
    ":^*.c",
    ":(exclude)a",
    ":!/dir/sub",
    ":!:/a",
    ":(exclude,icase)DIR",
    ":(exclude,glob)*/a",
    ":!..",
];

const INVALID: [&str; 12] = [
    "",
    ":(other)a",
    ":(top",
    ":(top,",
    ":(literal,glob)a",
    ":%a",
    ":\"a",
    ":(prefix:x)a",
    "../../..",
    "/",
    "/nowhere/a",
    ":(exclude",
];

const VARS: [&str; 4] = [
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// A repository with [`FILES`] and a submodule in the index.
fn repo(name: &str) -> Repo {
    let git = Repo::new(name, HashAlgo::Sha1);
    for file in FILES {
        git.write(file, b"");
    }
    git.git(&["add", "."]);
    let commit = format!("160000,{},module", "1".repeat(40));
    git.git(&["update-index", "--add", "--cacheinfo", &commit]);
    git
}

/// The matching files and the pathspecs that match nothing, or `None` if git
/// does not accept them.
type Matched = Option<(Vec<String>, Vec<String>)>;

fn theirs(git: &Repo, dir: &str, specs: &[&str]) -> Matched {
    let start = ["-C", if dir.is_empty() { "." } else { dir }];
    let run = |options: &[&str]| {
        let args = ["ls-files", "-z", "--full-name"];
        git.try_git(&[&start, &args[..], options, &["--"], specs].concat(), b"")
    };
    // With `--error-unmatch`, git lists only the first of the files that a
    // path with `:(icase)` names.
    let stderr = String::from_utf8(run(&["--error-unmatch"]).stderr).unwrap();
    if stderr.contains("fatal:") || stderr.contains("BUG:") {
        return None;
    }
    let files = String::from_utf8(run(&[]).stdout).unwrap();
    let files = files.split_terminator('\0').map(str::to_owned).collect();
    let unmatched = stderr.lines().filter_map(|line| {
        let spec = line.strip_prefix("error: pathspec '")?;
        Some(
            spec.strip_suffix("' did not match any file(s) known to git")?
                .to_owned(),
        )
    });
    Some((files, unmatched.collect()))
}

#[maybe_async::maybe_async]
async fn ours(git: &Repo, dir: &str, specs: &[&str]) -> Matched {
    let var = |name: &str| {
        let found = git.env.iter().find(|(key, _)| *key == name);
        found.map(|(_, value)| OsString::from(value))
    };
    let worktree = git.path("").canonicalize().unwrap();
    let global = GlobalMagic::from_vars(var).ok()?;
    let pathspec = Pathspec::parse(specs, dir.as_bytes(), &worktree, global).await;
    let pathspec = pathspec.ok()?;
    let options = ReadOptions::default();
    let index = IndexState::read(HashAlgo::Sha1, git.index_path(), &options).await;
    let index = index.unwrap();
    let mut seen = Seen::default();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let mut files = Vec::new();
    for entry in index.entries() {
        if pathspec.matches_entry(entry, &mut seen).is_some() {
            let name = [&entry.name[..], b"/"].concat();
            assert!(name.starts_with(pathspec.common_prefix()), "{specs:?}");
            files.push(text(&entry.name));
        }
    }
    let unmatched = pathspec.unmatched(&seen).map(text).collect();
    Some((files, unmatched))
}

#[maybe_async::maybe_async]
async fn compare(git: &Repo, dir: &str, specs: &[&str]) {
    let ours = ours(git, dir, specs).await;
    assert_eq!(
        ours,
        theirs(git, dir, specs),
        "{specs:?} in '{dir}', {:?}",
        git.env
    );
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn matches_are_the_same_as_gits() {
    let git = repo("pathspec-match");
    for dir in ["", "dir/", "dir/sub/"] {
        for spec in SPECS {
            // Git aborts, and a program cannot give this one in a directory.
            if !dir.is_empty() && spec.starts_with(":(prefix") {
                continue;
            }
            compare(&git, dir, &[spec]).await;
        }
        for exclude in EXCLUDES {
            compare(&git, dir, &[":/", exclude]).await;
            // Before git's commit 16abad3360, exclusions were matched wrongly
            // if the others had a directory in common, so one is at the top.
            compare(&git, dir, &["*.c", "a", ":/README", exclude, "missing"]).await;
        }
    }
    for exclude in EXCLUDES.into_iter().filter(|spec| *spec != ":!..") {
        compare(&git, "", &[exclude]).await;
    }
    compare(&git, "", &["dir/a", "dir/sub", "dir/sub/a"]).await;
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn variables_apply_to_all() {
    let mut git = repo("pathspec-vars");
    let specs = [
        "*.c",
        "dir/*",
        ":(glob)*.c",
        ":(literal)star*",
        "STAR*",
        ":/a",
        ":!dir",
    ];
    for set in 0..16 {
        let set = VARS.iter().enumerate().filter(|(i, _)| set >> i & 1 == 1);
        git.env = set.map(|(_, name)| (*name, "1".into())).collect();
        for spec in specs {
            compare(&git, "", &[spec]).await;
        }
        compare(&git, "dir/", &["*.c", "../DIR"]).await;
    }
    git.env = vec![(VARS[0], "maybe".into())];
    let refused = ours(&git, "", &["a"]).await;
    assert_eq!(refused, None);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn invalid_pathspecs_are_refused() {
    let git = repo("pathspec-invalid");
    for spec in INVALID {
        assert_eq!(theirs(&git, "dir/", &[spec]), None, "{spec}");
        compare(&git, "dir/", &[spec]).await;
    }
    let global = GlobalMagic::default();
    let error = Pathspec::parse(&[":(attr:text)a"], b"", &git.path(""), global).await;
    assert!(matches!(error, Err(PathspecError::Attributes { .. })));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn absolute_paths_are_found() {
    let git = repo("pathspec-absolute");
    let top = git.path("").canonicalize().unwrap();
    symlink(&top, git.path(".git/link")).unwrap();
    symlink(top.join("dir"), git.path("dir/link")).unwrap();
    let top = top.to_str().unwrap();
    for path in [
        "",
        "/",
        "/dir",
        "/dir/",
        "/dir/../a",
        "/dir/*.c",
        "/.git/link/dir",
        "/.git/link",
        "/../a",
        "x/a",
        "/dir/link/a",
        "/missing/a",
        "/.git/missing/a",
    ] {
        let spec = format!("{top}{path}");
        compare(&git, "dir/", &[&spec]).await;
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn symbolic_links_are_noticed() {
    let git = repo("pathspec-symlink");
    symlink("dir", git.path("link")).unwrap();
    for spec in [
        "link",
        "link/",
        "link/a",
        "link/*",
        "dir/a",
        "dir/*",
        "missing/a",
        "l*/a",
        ":/link/a",
    ] {
        let global = GlobalMagic::default();
        let pathspec = Pathspec::parse(&[spec], b"", &git.path(""), global).await;
        let result = pathspec.unwrap().check_symlinks(&git.path("")).await;
        let theirs = git.try_git(&["add", "-n", "--", spec], b"").stderr;
        let theirs = String::from_utf8(theirs).unwrap();
        let is_beyond = matches!(result, Err(PathspecError::BeyondSymlink { .. }));
        assert_eq!(
            is_beyond,
            theirs.contains("beyond a symbolic link"),
            "{spec}: {theirs}"
        );
    }
}

#[maybe_async::maybe_async]
async fn parse(specs: &[&str]) -> Pathspec {
    let top = std::path::Path::new("/");
    let pathspec = Pathspec::parse(specs, b"", top, GlobalMagic::default()).await;
    pathspec.unwrap()
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn kinds_are_as_documented_by_git() {
    use MatchKind::{Exact, Leading, Recursive, Wildcard};
    use Target::{Directory, File, Parent};

    for (spec, name, target, expected) in [
        // The table above `match_pathspec_item`.
        ("a/b", "a/b", File, Some(Exact)),
        ("a/b", "a/b/", Directory, Some(Recursive)),
        ("a/b", "a/b/c", File, Some(Recursive)),
        ("a/b/", "a/b", File, None),
        ("a/b/", "a/b", Directory, Some(Exact)),
        ("a/b/", "a/b/", Directory, Some(Exact)),
        ("a/b/", "a/b/c", File, Some(Recursive)),
        ("a/b/c", "a/b", Directory, None),
        ("a/b/c", "a/b", Parent, Some(Leading)),
        ("a/b/c", "a/b/", Parent, Some(Leading)),
        ("a/b/c", "a/b/c", File, Some(Exact)),
        ("a/bc", "a/b", Parent, None),
        ("a/*.c", "a/", Parent, Some(Leading)),
        ("a/*.c", "b/", Parent, None),
        ("a/*.c", "a/x.c", File, Some(Wildcard)),
        ("*.c", "a/", Parent, Some(Leading)),
        ("*.c", "a/", Directory, None),
    ] {
        let pathspec = parse(&[spec]).await;
        let kind = pathspec.matches(name.as_bytes(), target);
        assert_eq!(kind, expected, "{spec} {name} {target:?}");
    }
    let pathspec = parse(&["a", ":!a/b/*.c"]).await;
    assert_eq!(pathspec.matches(b"a/b/", Parent), Some(Recursive));
    assert_eq!(pathspec.matches(b"a/b/x.c", File), None);
    // From git's commit 16abad3360.
    let pathspec = parse(&["a/b", "a/c", ":!x/b", ":!zz"]).await;
    assert_eq!(pathspec.matches(b"a/b/m", File), Some(Recursive));
    let pathspec = parse(&["dir/a", ":(top,exclude)"]).await;
    assert_eq!(pathspec.matches(b"dir/a", File), None);
    let none = parse(&[]).await;
    assert!(none.is_empty());
    assert_eq!(none.matches(b"a", File), Some(Recursive));
}
