//! `inkwell::object_name` against `git rev-parse` and `git cat-file`.
#![cfg(unix)]

mod common;

use common::repo::Repo;
use inkwell::hash::{HashAlgo, ObjectId};
use inkwell::object_name::*;
use inkwell::odb::{ObjectStore, ObjectType, hash_object};
use inkwell::read_cache::IndexConfig;
use inkwell::refs::FileRefOptions;
use inkwell::repository::Repository;

/// The time of the first commit. Each later step is an hour after it.
const START: u64 = 1_700_000_000;
const ALGOS: [HashAlgo; 2] = [HashAlgo::Sha1, HashAlgo::Sha256];

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> Repository {
    let config = IndexConfig::default();
    let refs = FileRefOptions::default();
    let (dir, tree) = (git.path(".git"), git.path(""));
    Repository::open(&dir, &tree, git.hash_algo(), config, refs)
        .await
        .unwrap()
}

fn settings(git: &Repo) -> NameSettings {
    let output = git.try_git(&["config", "--list", "-z"], b"").stdout;
    let entries = output.split(|&byte| byte == 0).filter(|e| !e.is_empty());
    let entries = entries.map(|entry| {
        let mut parts = entry.splitn(2, |&byte| byte == b'\n').map(<[u8]>::to_vec);
        (parts.next().unwrap(), parts.next())
    });
    NameSettings::from_config(git.hash_algo(), &entries.collect::<Vec<_>>()).unwrap()
}

fn set_time(git: &mut Repo, hours: u64) {
    let time = START + hours * 3600;
    let date = format!("{time} +0130");
    git.env = vec![
        ("GIT_AUTHOR_DATE", date.clone()),
        ("GIT_COMMITTER_DATE", date),
        ("GIT_TEST_DATE_NOW", time.to_string()),
    ];
}

/// A repository with one of everything that a name can refer to.
fn repo_with_history(test: &str, algo: HashAlgo) -> Repo {
    use std::os::unix::fs::symlink;

    let mut git = Repo::new(test, algo);
    set_time(&mut git, 0);
    git.write("a", b"a\n");
    git.write("dir/b", b"b\n");
    git.write("dir/sub/c", b"c\n");
    for (name, target) in [
        ("link", "dir/b"),
        ("dirlink", "dir"),
        ("dir/up", "../a"),
        ("dir/top", ".."),
        ("dir/out", "../../x/y"),
        ("absolute", "/etc/passwd"),
        ("loop", "loop"),
        ("dangling", "nowhere"),
        ("dot", "./a"),
        ("through", "dirlink//sub/c"),
        ("file-as-dir", "a/b"),
    ] {
        symlink(target, git.path(name)).unwrap();
    }
    git.git(&["add", "."]);
    git.git(&["commit", "-qm", "first: a (b)"]);
    for (hours, message) in [(1, "second fix"), (2, "third\n\nbody: Fix")] {
        set_time(&mut git, hours);
        git.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }
    set_time(&mut git, 3);
    git.git(&["checkout", "-q", "-b", "side", "HEAD~2"]);
    git.git(&["commit", "-q", "--allow-empty", "-m", "!side"]);
    set_time(&mut git, 4);
    git.git(&["checkout", "-q", "main"]);
    git.git(&["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    git.git(&["tag", "-m", "one", "v1", "HEAD~1"]);
    git.git(&["tag", "-m", "nested", "v2", "v1"]);
    git.git(&["tag", "-m", "tree", "tree-tag", "HEAD^{tree}"]);
    git.git(&["tag", "blob-tag", "HEAD:a"]);
    set_time(&mut git, 5);
    git.git(&["checkout", "-q", "HEAD~2"]);
    git.git(&["checkout", "-q", "-b", "topic/x"]);
    git.git(&["checkout", "-q", "main"]);
    set_time(&mut git, 6);
    git.git(&["commit", "-q", "--allow-empty", "-m", "last"]);

    git.git(&["branch", "both", "HEAD~1"]);
    git.git(&["tag", "both", "HEAD~2"]);
    let short = git.git(&["rev-parse", "--short=6", "HEAD~1"]);
    git.git(&["branch", &short, "side"]);
    let whole = git.git(&["rev-parse", "HEAD~1"]);
    git.git(&["update-ref", &format!("refs/heads/{whole}"), "side"]);
    let remote = "refs/remotes/origin";
    git.git(&["update-ref", &format!("{remote}/main"), "HEAD~1"]);
    git.git(&["update-ref", &format!("{remote}/both"), "HEAD~1"]);
    git.git(&["update-ref", "refs/custom/x", "HEAD~2"]);
    git.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    git.git(&["symbolic-ref", "refs/heads/nowhere", "refs/heads/missing"]);
    git.write(".git/refs/heads/broken", b"nonsense\n");

    for (key, value) in [
        ("remote.origin.url", "https://example.com/x"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/main"),
        ("branch.side.remote", "."),
        ("branch.side.merge", "refs/heads/main"),
        ("branch.both.remote", "origin"),
        ("branch.both.merge", "refs/heads/both"),
        ("branch.topic/x.remote", "origin"),
        ("branch.topic/x.merge", "refs/pull/1"),
    ] {
        git.git(&["config", key, value]);
    }

    // A conflict, and the worktree without a file that is in the index.
    let blob = git.git(&["rev-parse", "HEAD:a"]);
    let entries = [1, 2, 3].map(|stage| format!("100644 {blob} {stage}\tdir/conflict\n"));
    git.git_stdin(
        &["update-index", "--index-info"],
        entries.concat().as_bytes(),
    );
    git.write("untracked", b"");
    set_time(&mut git, 7);
    git
}

/// Names that git and inkwell must agree on.
const NAMES: &str = "\
HEAD|@|main|heads/main|refs/heads/main|side|v1|v2|tags/v1|tree-tag|blob-tag|origin|origin/main|\
origin/HEAD|remotes/origin/main|topic/x|both|heads/both|nowhere|broken|missing|custom/x|FETCH_HEAD|\
|/|//|.|..|main/|/main|./main|main.lock|a|config|refs|refs/heads|\
HEAD^|HEAD^1|HEAD^2|HEAD^3|HEAD^0|HEAD~|HEAD~0|HEAD~1|HEAD~2|HEAD~99|HEAD~1^2|HEAD~^2~|HEAD^^|\
HEAD~1~1|HEAD~99999999999|HEAD^99999999999|HEAD~-1|HEAD~x|~|^|^0|v2^|v2^0|v2~2|tree-tag^0|\
blob-tag^|main~3^{}|\
HEAD^{}|HEAD^{commit}|HEAD^{tree}|HEAD^{blob}|HEAD^{tag}|HEAD^{object}|HEAD^{nonsense}|HEAD^{|^{}|\
v1^{}|v2^{}|v2^{tag}|v2^{commit}|v2^{tree}|v2^{object}|v1^{blob}|tree-tag^{tree}|tree-tag^{commit}|\
tree-tag^{}|blob-tag^{blob}|blob-tag^{}|v2^{tree}^{tree}|v2^{commit}~1^{tree}|HEAD^{tree}~1|\
HEAD^{/fix}|HEAD^{/first}|HEAD^{/}|HEAD^{/nope}|HEAD^{/^merge}|HEAD^{/!-last}|HEAD^{/!!side}|\
HEAD^{/!x}|v2^{/second}|HEAD^{/a (b)}|HEAD^{/first: a}|HEAD^{/third.*Fix}|HEAD^{/Fix$}|\
HEAD^{/first}^{tree}|HEAD^{/first}:a|HEAD^{tree}^{/x}|HEAD^{/(}|\
:/fix|:/^side|:/!!side|:/!-last|:/nope|:/|:/!|:/last|:/merge|:/first: a|:/[|:/third.*body|\
HEAD@{0}|HEAD@{1}|HEAD@{2}|HEAD@{99}|main@{0}|main@{1}|main@{4}|main@{5}|main@{6}|@{0}|@{1}|@{5}|\
@{99}|side@{0}|side@{1}|side@{2}|v1@{0}|v1@{1}|both@{0}|topic/x@{0}|origin/main@{0}|refs/heads/main@{2}|\
main@{1}~1|main@{1}^{tree}|main@{1}:a|main@{ 1}|main@{}|@{}|main@{-1}|HEAD@{1}@{1}|\
main@{1 hour ago}|main@{2.hours.ago}|main@{90 minutes ago}|main@{yesterday}|main@{4 hours ago}|\
main@{1700000000}|main@{1700003600}|main@{1700007300}|main@{1700007200 +0000}|main@{now}|\
main@{2023-11-14 23:30:00 +0000}|main@{2020-01-01}|side@{1.hour.ago}|@{3 hours ago}|main@{nonsense}|\
main@{2023-11-15 00:30:00 +0100}|\
@{-1}|@{-2}|@{-3}|@{-4}|@{-5}|@{-9}|@{-0}|@{-x}|@{-1}~1|@{-1}@{0}|@{-3}@{0}|@{-1}x|@{-2}x|@{-2}@|@{-3}x|@{-1}^{tree}|x@{-1}|\
@{-2}^{commit}|@{-1}:a|\
@{u}|@{upstream}|@{UPSTREAM}|@{U}|main@{u}|main@{upstream}|side@{u}|both@{u}|topic/x@{u}|\
missing@{u}|custom@{u}|HEAD@{u}|@@{u}|@@{0}|@@{1}|@@|@~1|@^{tree}|@:a|@{u}~1|@{u}^{tree}|@{u}:a|\
@{u}@{0}|main@{u}@{u}|@{-1}@{u}|@{-3}@{u}|main@{ux}|@{push}|main@{push}|side@{push}|both@{push}|\
both@{PUSH}~1|topic/x@{push}|missing@{push}|@foo|foo@|\
HEAD:|HEAD:a|HEAD:dir|HEAD:dir/|HEAD:dir/b|HEAD:dir/b/|HEAD:dir//b|HEAD:/a|HEAD:dir/sub/c|HEAD:link|\
HEAD:nope|HEAD:dir/nope|HEAD:a/b|HEAD:untracked|v2:a|tree-tag:a|blob-tag:a|HEAD^{tree}:dir/b|\
HEAD~2:dir/b|nope:a|HEAD:a:b|HEAD:dir^{tree}|main:a~1|:a|:0:a|:1:a|:4:a|:dir/b|:dir|:nope|\
:untracked|::a|:|:0:|:dir/conflict|:0:dir/conflict|:1:dir/conflict|:3:dir/conflict|:link|:a~1|\
HEAD:./a|:./a|HEAD:../a|:../a|HEAD:./dir/../a|HEAD:./|:.//dir/./b|HEAD:.|\
v1-0-gHEAD|v1-0-g|x-1-g1|-1-g1";

/// What `git rev-parse` prints on stderr, without the parts for the user.
fn warnings(stderr: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(stderr);
    let warnings = text.lines().filter_map(|l| l.strip_prefix("warning: "));
    warnings.map(str::to_owned).collect()
}

/// Resolve `name` with both, and compare the results.
#[maybe_async::maybe_async]
async fn check(git: &Repo, repo: &Repository, settings: &NameSettings, name: &str) {
    let options = ResolveOptions {
        prefix: Some(Vec::new()),
        now: Some(START + 7 * 3600),
        ..ResolveOptions::default()
    };
    let theirs = git.try_git(&["rev-parse", "--verify", "--end-of-options", name], b"");
    let hex = String::from_utf8(theirs.stdout).unwrap();
    let mut names = Names::new(repo, settings);
    let ours = names.resolve(name.as_bytes(), &options).await;
    let stderr = String::from_utf8_lossy(&theirs.stderr);
    if !theirs.status.success() {
        assert!(ours.is_err(), "{name}: {ours:?}, but git says {stderr}");
        return;
    }
    let ours = ours.unwrap_or_else(|e| panic!("{name}: {e}, but git finds {hex}"));
    assert_eq!(ours.oid.to_string(), hex.trim_end(), "{name}");
    let ours: Vec<_> = names.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(ours, warnings(&theirs.stderr), "{name}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn names_match_git() {
    for algo in ALGOS {
        let git = repo_with_history("names", algo);
        let repo = open(&git).await;
        let settings = settings(&git);
        let mut names: Vec<_> = NAMES.split('|').map(str::to_owned).collect();
        for name in ["HEAD", "HEAD~1", "v2", "HEAD^{tree}", "HEAD:a"] {
            let hex = git.git(&["rev-parse", name]);
            names.extend([
                hex.clone(),
                hex[..7].to_owned(),
                hex[..7].to_uppercase(),
                hex[..6].to_owned(),
                hex[..3].to_owned(),
                format!("{hex}^{{}}"),
                format!("{}^{{tree}}", &hex[..8]),
                format!("v1-3-g{}", &hex[..8]),
                format!("v1-3-g{}~1", &hex[..8]),
                format!("v1.lock-3-g{}", &hex[..8]),
                format!("a:b-3-g{}", &hex[..8]),
            ]);
        }
        names.push("1".repeat(algo.hexsz()));
        names.push(format!("{}^{{}}", "1".repeat(algo.hexsz())));
        for name in &names {
            check(&git, &repo, &settings, name).await;
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn settings_change_the_result() {
    let git = repo_with_history("names-settings", HashAlgo::Sha1);
    let repo = open(&git).await;
    let push = [
        "main@{push}",
        "side@{push}",
        "both@{push}",
        "topic/x@{push}",
    ];
    let config = |args: &[&str]| git.git(&[&["config"], args].concat());
    for value in ["nothing", "current", "upstream", "simple", "matching"] {
        config(&["push.default", value]);
        for name in push {
            check(&git, &repo, &settings(&git), name).await;
        }
    }
    for (key, value) in [
        ("remote.other.fetch", "refs/heads/*:refs/custom/*"),
        ("remote.other.url", "other"),
        ("branch.side.pushRemote", "other"),
        ("remote.pushDefault", "other"),
        ("remote.other.push", "refs/heads/both:refs/heads/x"),
        ("remote.other.mirror", "true"),
        ("remote.other.push", "refs/heads/*:refs/heads/*"),
        ("remote.origin.fetch", "^refs/heads/main"),
        ("branch.both.merge", "refs/heads/first"),
        ("branch.main.remote", "https://example.com/x"),
    ] {
        config(&["--add", key, value]);
        for name in push.into_iter().chain(["main@{u}", "both@{u}", "side@{u}"]) {
            check(&git, &repo, &settings(&git), name).await;
        }
    }
    config(&["core.warnAmbiguousRefs", "false"]);
    for name in ["both", "both@{0}", &git.git(&["rev-parse", "HEAD~1"])] {
        check(&git, &repo, &settings(&git), name).await;
    }
}

/// `git rev-parse NAME` explains what is wrong with a path.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn paths_are_explained() {
    let git = repo_with_history("names-paths", HashAlgo::Sha1);
    let repo = open(&git).await;
    let settings = NameSettings::default();
    for (dir, name, suggestion) in [
        ("", "HEAD:nope", None),
        ("", "HEAD:untracked", None),
        ("dir", "HEAD:b", Some("HEAD:dir/b")),
        ("dir", "HEAD:nope", None),
        ("dir", "HEAD:./nope", None),
        ("dir", ":b", Some(":0:dir/b")),
        ("dir", ":conflict", Some(":1:dir/conflict")),
        ("", ":dir/conflict", Some(":1:dir/conflict")),
        ("", ":3:a", Some(":0:a")),
        ("", ":untracked", None),
        ("", ":nope", None),
        ("", "nope:a", None),
    ] {
        let theirs = git.try_git(&["-C", &format!("./{dir}"), "rev-parse", name], b"");
        let stderr = String::from_utf8(theirs.stderr).unwrap();
        let theirs = stderr.lines().next().unwrap();
        let theirs = theirs.strip_prefix("fatal: ").unwrap();
        let options = ResolveOptions {
            prefix: Some(dir.into()),
            ..ResolveOptions::default()
        };
        let mut names = Names::new(&repo, &settings);
        let ours = names.resolve(name.as_bytes(), &options).await.unwrap_err();
        match &ours {
            NameError::NoPath {
                reason,
                suggestion: ours,
                ..
            } => {
                assert_eq!(reason, theirs);
                assert_eq!(ours.as_deref(), suggestion.map(str::as_bytes), "{name}");
            }
            // Git adds a full stop.
            other => assert_eq!(format!("{other}."), theirs),
        }
        if let Some(suggestion) = suggestion {
            assert!(stderr.contains(&format!("'{suggestion}'")), "{stderr}");
            let meant = names.resolve(suggestion.as_bytes(), &options).await;
            assert!(meant.is_ok(), "{meant:?}");
        }
    }
    let ours = |name: &'static str, prefix: Option<&str>| {
        let prefix = prefix.map(|prefix| prefix.as_bytes().to_vec());
        let options = ResolveOptions {
            prefix,
            ..ResolveOptions::default()
        };
        (name, options)
    };
    for (name, prefix, found) in [
        ("HEAD:./b", Some("dir"), Some("HEAD:dir/b")),
        ("HEAD:../a", Some("dir/"), Some("HEAD:a")),
        (":../dir//./sub/../b", Some("dir/sub"), None),
        (":../../dir/./b", Some("dir/sub"), Some("HEAD:dir/b")),
        ("HEAD:../../a", Some("dir"), None),
        ("HEAD:./a", None, None),
    ] {
        let (name, options) = ours(name, prefix);
        let resolved = Names::new(&repo, &settings);
        let mut resolved = resolved;
        let resolved = resolved.resolve(name.as_bytes(), &options).await;
        let theirs = found.map(|found| git.git(&["rev-parse", found]));
        let resolved = resolved.ok().map(|resolved| resolved.oid.to_string());
        assert_eq!(resolved, theirs, "{name}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn symlinks_are_followed() {
    let git = repo_with_history("names-links", HashAlgo::Sha1);
    let repo = open(&git).await;
    let settings = NameSettings::default();
    let options = ResolveOptions {
        follow_symlinks: true,
        ..ResolveOptions::default()
    };
    for path in [
        "",
        "a",
        "link",
        "dirlink",
        "dirlink/b",
        "dir/up",
        "dir/top",
        "dir/top/a",
        "dir/out",
        "dirlink/out",
        "absolute",
        "absolute/x",
        "loop",
        "loop/x",
        "dangling",
        "dangling/x",
        "dot",
        "through",
        "file-as-dir",
        "a/b",
        "nope",
        "dir/nope",
        "dirlink/nope",
        "dir/",
        "dirlink/",
        "dir//b",
        "dir/top/dir/top/link",
        "dir/..",
        "dir/../a",
        "dirlink/../a",
    ] {
        let name = format!("HEAD:{path}");
        let format = "--batch-check=%(objectname)";
        let theirs = git.git_stdin(&["cat-file", "--follow-symlinks", format], name.as_bytes());
        let mut names = Names::new(&repo, &settings);
        let ours = names.resolve(name.as_bytes(), &options).await;
        let ours = match ours {
            Ok(found) => {
                assert_eq!(found.path.as_deref(), Some(path.as_bytes()));
                format!("{}", found.oid)
            }
            Err(NameError::SymlinkLeavesTree { target, .. }) => {
                let shown = String::from_utf8(target).unwrap();
                format!("symlink {}\n{shown}", shown.len())
            }
            Err(NameError::DanglingSymlink { .. }) => format!("dangling {}\n{name}", name.len()),
            Err(NameError::SymlinkLoop { .. }) => format!("loop {}\n{name}", name.len()),
            Err(NameError::NotDirectory { .. }) => format!("notdir {}\n{name}", name.len()),
            Err(NameError::NoPath { .. }) => format!("{name} missing"),
            Err(error) => panic!("{name}: {error}"),
        };
        assert_eq!(ours, theirs, "{name}");
    }
}

fn blob(algo: HashAlgo, text: &str) -> String {
    hash_object(algo, ObjectType::Blob, text.as_bytes()).to_string()
}

/// For each ID, the texts of two blobs that start with the same four digits.
fn colliding_blobs(algo: HashAlgo, oids: &[String]) -> Vec<Vec<String>> {
    let mut found = vec![Vec::new(); oids.len()];
    for text in (0..).map(|n: u32| n.to_string()) {
        let hex = blob(algo, &text);
        let starts_alike = |oid: &String| oid[..4] == hex[..4];
        if let Some(n) = oids.iter().position(starts_alike) {
            found[n].push(text);
            if found.iter().all(|texts| texts.len() >= 2) {
                break;
            }
        }
    }
    found
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn short_ids_match_git() {
    for algo in ALGOS {
        let git = repo_with_history("names-short", algo);
        std::fs::remove_file(git.path(".git/refs/heads/broken")).unwrap();
        let repo = open(&git).await;
        let oids = ["HEAD", "HEAD^{tree}", "v1", "v2"];
        let oids = oids.map(|name| git.git(&["rev-parse", name]));
        let texts = colliding_blobs(algo, &oids);
        for texts in &texts {
            git.git_stdin(&["hash-object", "-w", "--stdin"], texts[0].as_bytes());
        }
        let first = blob(algo, &texts[0][0]);
        for packed in [false, true] {
            if packed {
                git.git(&["repack", "-adkq"]);
                git.git_stdin(&["hash-object", "-w", "--stdin"], texts[0][1].as_bytes());
            }
            for hex in &oids {
                for (hint, expect) in [
                    ("none", None),
                    ("commit", Some(Expect::Commit)),
                    ("committish", Some(Expect::Committish)),
                    ("tree", Some(Expect::Tree)),
                    ("treeish", Some(Expect::Treeish)),
                    ("blob", Some(Expect::Blob)),
                ] {
                    let config = format!("core.disambiguate={hint}");
                    let entry = (b"core.disambiguate".to_vec(), Some(hint.into()));
                    let settings = NameSettings::from_config(algo, &[entry]).unwrap();
                    assert_eq!(settings.disambiguate, expect);
                    for suffix in ["", "^{commit}", "^{tree}", "^{}", "^{blob}", "~0", ":a"] {
                        let name = format!("{}{suffix}", &hex[..4]);
                        let args = ["-c", &config, "rev-parse", "--verify", &name];
                        let theirs = git.try_git(&args, b"");
                        let mut names = Names::new(&repo, &settings);
                        let options = ResolveOptions::default();
                        let ours = names.resolve(name.as_bytes(), &options).await;
                        let stderr = String::from_utf8_lossy(&theirs.stderr);
                        match ours {
                            Ok(found) => {
                                let hex = String::from_utf8_lossy(&theirs.stdout);
                                assert_eq!(found.oid.to_string(), hex.trim_end(), "{name} {hint}");
                            }
                            Err(error) => {
                                assert!(!theirs.status.success(), "{name} {hint}: {error}");
                                if let NameError::Ambiguous { candidates, .. } = error {
                                    let theirs =
                                        stderr.lines().skip_while(|l| !l.contains("candidates"));
                                    let theirs =
                                        theirs.skip(1).filter_map(|l| l.strip_prefix("hint:   "));
                                    let ours = candidates.into_iter().map(|c| c.description);
                                    let ours = ours.map(|line| String::from_utf8(line).unwrap());
                                    let ours: Vec<_> = ours.collect();
                                    assert_eq!(ours, theirs.collect::<Vec<_>>(), "{name} {hint}");
                                }
                            }
                        }
                    }
                }
                let theirs = git.git(&["rev-parse", &format!("--disambiguate={}", &hex[..4])]);
                let mut theirs: Vec<_> = theirs.lines().collect();
                theirs.sort_unstable();
                let prefix = inkwell::odb::OidPrefix::parse(algo, &hex.as_bytes()[..4]);
                let ours = repo.find_prefix(&prefix.unwrap()).await.unwrap();
                let ours: Vec<_> = ours.iter().map(ObjectId::to_string).collect();
                assert_eq!(ours, theirs);
            }

            let settings = NameSettings::default();
            let names = Names::new(&repo, &settings);
            for name in ["HEAD", "HEAD~1", "HEAD^{tree}", "v1", &first] {
                let oid = git.oid(&git.git(&["rev-parse", name]));
                for len in [4, 5, 6, 12, 39, 40, 64] {
                    let theirs = git.git(&["rev-parse", &format!("--short={len}"), name]);
                    let ours = names.abbreviate(&oid, Some(len)).await;
                    assert_eq!(ours.unwrap(), theirs);
                }
                let theirs = git.git(&["rev-parse", "--short", name]);
                let ours = names.abbreviate(&oid, None).await;
                assert_eq!(ours.unwrap(), theirs);
            }
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn refs_are_expanded_and_shortened() {
    let git = repo_with_history("names-refs", HashAlgo::Sha1);
    let repo = open(&git).await;
    let settings = settings(&git);
    let mut names = Names::new(&repo, &settings);

    let refs = git.git(&["for-each-ref", "--format=%(refname) %(refname:short)"]);
    for line in refs.lines() {
        let (full, short) = line.split_once(' ').unwrap();
        // `%(refname:short)` is strict, as `core.warnAmbiguousRefs` is on.
        let ours = names.shorten_ref(full.as_bytes(), true).await.unwrap();
        assert_eq!(ours, short.as_bytes(), "{full}");
    }
    for name in [
        "main", "both", "origin", "@{u}", "@{-1}", "side@{u}", "@", "nope",
    ] {
        let args = ["rev-parse", "--symbolic-full-name", name];
        let theirs = String::from_utf8(git.try_git(&args, b"").stdout).unwrap();
        let found = names.dwim_ref(name.as_bytes()).await.unwrap();
        let ours = match found.as_slice() {
            [only] => String::from_utf8(only.target.clone()).unwrap(),
            _ => String::new(),
        };
        // Git prints the name itself if it is not clear or nothing.
        let theirs = theirs
            .lines()
            .next()
            .filter(|line| line.starts_with("refs/"));
        assert_eq!(ours, theirs.unwrap_or(""), "{name}");
    }
    let found = names.dwim_ref(b"both").await.unwrap();
    let found: Vec<_> = found.iter().map(|r| r.name.as_slice()).collect();
    assert_eq!(found, [b"refs/tags/both".as_slice(), b"refs/heads/both"]);
    let found = names.dwim_log(b"both").await.unwrap();
    let found: Vec<_> = found.iter().map(|r| r.name.as_slice()).collect();
    assert_eq!(found, [b"refs/heads/both".as_slice()]);

    for name in [
        "x",
        "x/y",
        "@{-1}",
        "@{-2}",
        "@{-1}/x",
        "@{-99}",
        "HEAD",
        "@",
        "-x",
        "x..y",
        "x.lock",
        "a b",
        "@{u}",
        "side@{u}",
        "refs/heads/x",
        "",
    ] {
        let theirs = git.try_git(&["check-ref-format", "--branch", name], b"");
        let ours = names.branch_ref(name.as_bytes()).await;
        let short = String::from_utf8(theirs.stdout).unwrap();
        assert_eq!(theirs.status.success(), ours.is_ok(), "{name}: {ours:?}");
        if let Ok(ours) = ours {
            assert_eq!(ours, format!("refs/heads/{}", short.trim_end()).as_bytes());
        }
    }
    for (name, valid) in [
        ("v1", true),
        ("-v1", false),
        ("HEAD", false),
        ("a b", false),
    ] {
        assert_eq!(tag_ref(name.as_bytes()).is_ok(), valid, "{name}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn merge_bases_match_git() {
    let git = repo_with_history("names-bases", HashAlgo::Sha1);
    std::fs::remove_file(git.path(".git/refs/heads/broken")).unwrap();
    // Random history with several bases, whose dates are partly wrong.
    let mut rng = common::Rng::new(3);
    let tree = git.git(&["rev-parse", "HEAD^{tree}"]);
    let mut import = String::new();
    for n in 1..=60 {
        let time = START + rng.below(40) as u64 * 60 + n * 30;
        import += &format!("commit refs/random/{n}\nmark :{n}\n");
        import += &format!("committer A <a@example.com> {time} +0000\ndata 1\nx\n");
        let mut parents = Vec::new();
        for _ in 0..[1, 1, 2, 2, 3, 0][rng.below(6)] {
            let parent = n.saturating_sub(1 + rng.below(6) as u64);
            if parent > 0 && !parents.contains(&parent) {
                parents.push(parent);
            }
        }
        for (i, parent) in parents.iter().enumerate() {
            import += &format!("{} :{parent}\n", ["from", "merge"][i.min(1)]);
        }
        import += &format!("M 040000 {tree} \n\n");
    }
    git.git_stdin(&["fast-import", "--quiet"], import.as_bytes());
    let repo = open(&git).await;
    let settings = NameSettings::default();
    let mut counts = [0; 4];
    for _ in 0..150 {
        let [one, two] = [(); 2].map(|()| format!("refs/random/{}", 1 + rng.below(60)));
        let oids = [&one, &two].map(|name| git.oid(&git.git(&["rev-parse", name])));
        let theirs = git
            .try_git(&["merge-base", "--all", &one, &two], b"")
            .stdout;
        let theirs = String::from_utf8(theirs).unwrap();
        let mut theirs: Vec<_> = theirs.lines().collect();
        let mut names = Names::new(&repo, &settings);
        let ours = names.merge_bases(&oids[0], &oids[1]).await.unwrap();
        let mut ours: Vec<_> = ours.iter().map(ObjectId::to_string).collect();
        ours.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(ours, theirs, "{one} {two}");
        counts[ours.len().min(3)] += 1;
    }
    assert!(
        counts[0] > 0 && counts[1] > 0 && counts[2] > 0,
        "{counts:?}"
    );

    let options = ResolveOptions::default();
    let mut names = Names::new(&repo, &settings);
    for (name, theirs) in [
        ("main...side", Some("side")),
        ("...v2", Some("v2^{}")),
        ("side...", Some("side")),
        ("HEAD", Some("HEAD")),
        ("main...tree-tag", None),
        ("main...refs/random/1", None),
        ("main...nope", None),
    ] {
        let ours = names.resolve_merge_base(name.as_bytes(), &options).await;
        let theirs = theirs.map(|name| git.git(&["rev-parse", name]));
        assert_eq!(ours.ok().map(|oid| oid.to_string()), theirs, "{name}");
    }

    // In a shallow clone, the last commit has no parents.
    let url = format!("file://{}", git.path("").display());
    git.git(&[
        "clone",
        "-q",
        "--depth=2",
        "--no-single-branch",
        &url,
        "shallow",
    ]);
    let config = IndexConfig::default();
    let (dir, top) = (git.path("shallow/.git"), git.path("shallow"));
    let refs = FileRefOptions::default();
    let shallow = Repository::open(&dir, &top, HashAlgo::Sha1, config, refs);
    let shallow = shallow.await.unwrap();
    let mut names = Names::new(&shallow, &settings);
    for name in [
        "HEAD",
        "HEAD~1",
        "HEAD~2",
        "HEAD^2",
        "HEAD~1^1",
        "HEAD^{/first}",
        ":/last",
    ] {
        let theirs = git.try_git(&["-C", "shallow", "rev-parse", "--verify", "-q", name], b"");
        let theirs = String::from_utf8(theirs.stdout).unwrap();
        let ours = names.resolve(name.as_bytes(), &options).await.ok();
        let ours = ours.map(|found| found.oid.to_string());
        assert_eq!(ours.unwrap_or_default(), theirs.trim_end(), "{name}");
    }
}

/// Where inkwell differs on purpose; see `plan/object-name.md`.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn differences_from_git() {
    let git = repo_with_history("names-differences", HashAlgo::Sha1);
    let repo = open(&git).await;
    let settings = settings(&git);
    let mut names = Names::new(&repo, &settings);
    let now = Some(START + 7 * 3600);
    let options = ResolveOptions {
        now,
        ..ResolveOptions::default()
    };

    // Older versions of git do not know the short form of `@{push}`.
    let short = names.resolve(b"main@{P}~1", &options).await.unwrap();
    let long = names.resolve(b"main@{push}~1", &options).await.unwrap();
    assert_eq!(short, long);

    // Git compares only the 40 digits of a SHA-1 ID.
    let long = git.git(&["rev-parse", "HEAD"]) + "0";
    assert!(git.try_git(&["rev-parse", &long], b"").status.success());
    let error = names.resolve(long.as_bytes(), &options).await;
    assert!(
        matches!(error, Err(NameError::NotFound { .. })),
        "{error:?}"
    );

    // Git reads all of `1}^{blob` as a date.
    assert!(
        git.try_git(&["rev-parse", "main@{1}^{blob}"], b"")
            .status
            .success()
    );
    let error = names.resolve(b"main@{1}^{blob}", &options).await;
    assert!(
        matches!(error, Err(NameError::WrongType { .. })),
        "{error:?}"
    );

    let within = ResolveOptions {
        within_reflog: true,
        ..options.clone()
    };
    let oldest = names.resolve(b"main@{2020-01-01}", &options).await;
    assert!(oldest.is_ok(), "{oldest:?}");
    let error = names.resolve(b"main@{2020-01-01}", &within).await;
    assert!(matches!(error, Err(NameError::NotFound { .. })));

    let required = ResolveOptions {
        require_path: true,
        ..options.clone()
    };
    let error = names.resolve(b"HEAD", &required).await;
    assert!(matches!(error, Err(NameError::PathRequired { .. })));
    let found = names.resolve(b"HEAD:dir/b", &required).await.unwrap();
    assert_eq!(
        (found.mode, found.path),
        (Some(0o100_644), Some(b"dir/b".to_vec()))
    );
}
