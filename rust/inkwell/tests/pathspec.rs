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
use inkwell::attr::AttrFiles;
use inkwell::hash::HashAlgo;
use inkwell::pathspec::{GlobalMagic, MatchKind, Pathspec, PathspecError, Seen, Target};
use inkwell::read_cache::{IndexConfig, IndexState, ReadOptions};
use inkwell::refs::FileRefOptions;
use inkwell::repository::Repository;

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

/// What [`attributes_repo`] is asked for.
const ATTRIBUTES: [&str; 34] = [
    ":(attr:foo)",
    ":(attr:foo)dir",
    ":(attr:foo)*.c",
    ":(attr:foo)missing",
    ":(attr:!foo)",
    ":(attr:-foo)",
    ":(attr:-foo bar)",
    ":(attr:  foo   bar )",
    ":(attr:foo !bar)",
    ":(attr:v=1)",
    ":(attr:v=2)",
    ":(attr:v=a\\,b)",
    ":(attr:v=)",
    ":(attr:v)",
    ":(attr:!v)",
    ":(attr:macro)",
    ":(attr:mv=x)",
    ":(attr:!macro)",
    ":(attr:indir)",
    ":(attr:onmodule)",
    ":(attr:binary)",
    ":(attr:-text)",
    ":(attr:nowhere)",
    ":(attr:builtin_objectmode=100644)",
    ":(attr:builtin_objectmode=100755)a",
    ":(attr:builtin_objectmode=120000)",
    ":(attr:builtin_objectmode=160000)",
    ":(attr:!builtin_objectmode)",
    ":(attr:builtin_other)",
    ":(attr:!builtin_other)a",
    ":(attr)a",
    ":(attr: )a",
    ":(top,attr:foo)",
    ":(attr:foo,icase)DIR",
];

const INVALID_ATTRIBUTES: [&str; 10] = [
    ":(attr:)a",
    ":(attr:foo,attr:foo)a",
    ":(attr:foo,attr: )a",
    ":(attr:f/o)a",
    ":(attr:--foo)a",
    ":(attr:!)a",
    ":(attr:-foo=1)a",
    ":(attr:v=a.b)a",
    ":(attr:v=a\\ b)a",
    ":(attr:v=a\\)a",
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

/// A repository in which files have attributes.
fn attributes_repo(name: &str) -> Repo {
    let git = Repo::new(name, HashAlgo::Sha1);
    for file in FILES {
        git.write(file, b"");
    }
    let top = b"*.c foo v=1\ndir/** bar\n[attr]macro mv=x\na macro\nmodule onmodule\n\
        dir/ nowhere\nab binary\nREADME v=a,b\nstar* v= -foo\n";
    git.write(".gitattributes", top);
    git.write("dir/.gitattributes", b"b.c -foo\nsub/a foo v\n");
    git.write("dir/sub/.gitattributes", b"* indir\n");
    symlink("a", git.path("link")).unwrap();
    git.git(&["add", "."]);
    // The index counts where there is no file.
    std::fs::remove_file(git.path("dir/sub/.gitattributes")).unwrap();
    git.git(&["update-index", "--force-remove", "dirt"]);
    git.git(&["init", "-q", "module"]);
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    git.git(&[&["-C", "module"], &commit[..]].concat());
    git.git(&["-c", "advice.addEmbeddedRepo=false", "add", "module"]);
    git.git(&["update-index", "--skip-worktree", "dir/sub/.gitattributes"]);
    git
}

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> (Repository, IndexState) {
    let (config, refs) = (IndexConfig::default(), FileRefOptions::default());
    let (git_dir, top) = (git.path(".git"), git.path(""));
    let repo = Repository::open(&git_dir, &top, HashAlgo::Sha1, config, refs).await;
    let options = ReadOptions::default();
    let index = IndexState::read(HashAlgo::Sha1, git.index_path(), &options).await;
    (repo.unwrap(), index.unwrap())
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
    let (repo, index) = open(git).await;
    let mut attributes = AttrFiles::new(&repo, &index);
    let mut seen = Seen::default();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let mut files = Vec::new();
    for entry in index.entries() {
        let kind = pathspec.matches_entry(entry, &mut attributes, &mut seen);
        if kind.await.unwrap().is_some() {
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
    for spec in INVALID_ATTRIBUTES {
        assert_eq!(theirs(&git, "", &[spec]), None, "{spec}");
        compare(&git, "", &[spec]).await;
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn attributes_are_matched() {
    let git = attributes_repo("pathspec-attributes");
    for dir in ["", "dir/"] {
        for spec in ATTRIBUTES {
            if spec.contains("builtin_objectmode") {
                continue;
            }
            compare(&git, dir, &[spec]).await;
            let exclude = spec.replace(":(", ":(exclude,");
            compare(&git, dir, &[":/", &exclude]).await;
            compare(&git, dir, &["*.c", ":/a", spec, ":!sub"]).await;
        }
    }
    // Git needs the file for this one.
    git.write("dir/sub/.gitattributes", b"* indir\n");
    for spec in ATTRIBUTES {
        compare(&git, "", &[spec]).await;
    }
    std::fs::remove_file(git.path("a")).unwrap();
    let mode = [":(attr:builtin_objectmode=100644)"];
    assert_eq!(theirs(&git, "", &mode), None);
    let (repo, index) = open(&git).await;
    let pathspec = parse(&mode).await;
    let mut files = AttrFiles::new(&repo, &index);
    let error = pathspec.matches(b"a", Target::File, &mut files).await;
    assert_eq!(error.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    // The path is compared first.
    let other = pathspec.matches(b"main.c", Target::File, &mut files).await;
    assert_eq!(other.unwrap(), Some(MatchKind::Recursive));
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

    let git = repo("pathspec-kinds");
    let (repo, index) = open(&git).await;
    let mut files = AttrFiles::new(&repo, &index);
    for (spec, name, target, expected) in [
        // Something in it can have the attribute.
        ("a/b", "a/b/", Parent, Some(Recursive)),
        (":(attr:x)a", "a/b/", Parent, Some(Recursive)),
        (":(attr:x)a", "a/b", File, None),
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
        let kind = pathspec.matches(name.as_bytes(), target, &mut files).await;
        assert_eq!(kind.unwrap(), expected, "{spec} {name} {target:?}");
    }
    for (specs, name, target, expected) in [
        (&["a", ":!a/b/*.c"][..], "a/b/", Parent, Some(Recursive)),
        (&["a", ":!a/b/*.c"], "a/b/x.c", File, None),
        (
            &["a", ":(exclude,attr:!x)"],
            "a/b/",
            Parent,
            Some(Recursive),
        ),
        (&["a", ":(exclude,attr:!x)"], "a/b", File, None),
        // From git's commit 16abad3360.
        (
            &["a/b", "a/c", ":!x/b", ":!zz"],
            "a/b/m",
            File,
            Some(Recursive),
        ),
        (&["dir/a", ":(top,exclude)"], "dir/a", File, None),
        (&[], "a", File, Some(Recursive)),
    ] {
        let pathspec = parse(specs).await;
        assert_eq!(pathspec.is_empty(), specs.is_empty());
        let kind = pathspec.matches(name.as_bytes(), target, &mut files).await;
        assert_eq!(kind.unwrap(), expected, "{specs:?} {name} {target:?}");
    }
}
