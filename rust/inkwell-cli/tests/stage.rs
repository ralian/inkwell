//! Tests of `ink stage` and `ink unstage`, which must do the same as
//! `git add` and `git reset -- <pathspec>...`.
#![cfg(unix)]

mod common;

use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, Output};

use common::{INK, Repo};

fn copy(repo: &Repo, from: &str, to: &str) {
    let mut command = Command::new("cp");
    // The time stamps matter to the index.
    let status = command.arg("-a").args([repo.path(from), repo.path(to)]);
    assert!(status.status().unwrap().success());
}

/// The index, and how it differs from `HEAD` and the files.
fn state(repo: &Repo) -> [String; 3] {
    let head = repo.run("git", &["rev-parse", "HEAD"], b"").stdout;
    [
        repo.git(&["ls-files", "-s", "-v"]),
        repo.git(&["status", "--porcelain", "-uall"]),
        String::from_utf8(head).unwrap(),
    ]
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

/// Run both programs with the same index and compare. The index is as before
/// afterwards. Returns what `ink` printed as errors.
fn compare(repo: &Repo, dir: &str, ink: &[&str], git: &[&str]) -> String {
    copy(repo, ".git/index", ".git/saved");
    // First, so that git has not stored the objects yet.
    let ours = repo.run_in(dir, INK, ink, b"");
    let our_state = state(repo);
    let missing = repo.run("git", &["fsck", "--strict"], b"");
    copy(repo, ".git/saved", ".git/index");
    let theirs = repo.run_in(dir, "git", git, b"");
    let their_state = state(repo);
    std::fs::rename(repo.path(".git/saved"), repo.path(".git/index")).unwrap();

    let what = format!("{ink:?} in '{dir}':\n{ours:?}\n{theirs:?}");
    assert_eq!(ours.status.code(), theirs.status.code(), "{what}");
    assert_eq!(our_state, their_state, "{what}");
    // Git can print what it does and then fail without having done it.
    if theirs.status.code() != Some(128) {
        assert_eq!(text(&ours.stdout), text(&theirs.stdout), "{what}");
    }
    assert!(missing.status.success(), "{what}: {missing:?}");
    assert!(!repo.path(".git/index.lock").exists(), "{what}");
    text(&ours.stderr)
}

fn compare_stage(repo: &Repo, dir: &str, args: &[&str]) -> String {
    let git = [&["add"], args].concat();
    compare(repo, dir, &[&["stage"], args].concat(), &git)
}

fn compare_unstage(repo: &Repo, dir: &str, specs: &[&str]) {
    let git_specs = if specs.is_empty() { &[":/"] } else { specs };
    for quiet in [&[][..], &["-q"]] {
        let ink = [&["unstage"], quiet, &["--"], specs].concat();
        let git = [&["reset"], quiet, &["--"], git_specs].concat();
        compare(repo, dir, &ink, &git);
    }
}

fn unmerged(repo: &Repo, name: &str) {
    let entries = [1, 2, 3].map(|stage| {
        let blob = repo.run("git", &["hash-object", "-w", "--stdin"], &[b'0' + stage]);
        let blob = text(&blob.stdout);
        format!("100644 {} {stage}\t{name}\n", blob.trim_end())
    });
    repo.git(&["rm", "-q", "--cached", "--ignore-unmatch", name]);
    let input = entries.concat();
    let output = repo.run("git", &["update-index", "--index-info"], input.as_bytes());
    assert!(output.status.success());
}

/// A repository with every kind of change in the work tree.
fn changed_repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write(".git/info/exclude", "*.o\n/ignored/\n");
    for file in [
        "same",
        "changed",
        "removed",
        "mode",
        "touched",
        "skipped",
        "assumed",
        "conflict",
        "conflict-removed",
        "to-dir",
        "to-link",
        "to-file/x",
        "to-file/y",
        "linked/x",
        "dir/a",
        "dir/b",
        "dir/sub/c",
        "tracked.o",
    ] {
        repo.write(file, file);
    }
    symlink("same", repo.path("link")).unwrap();
    repo.git(&["add", "-f", "."]);
    repo.git(&["commit", "-q", "-m", "files"]);
    for (option, file) in [
        ("--skip-worktree", "skipped"),
        ("--assume-unchanged", "assumed"),
    ] {
        repo.git(&["update-index", option, file]);
        repo.write(file, "other");
    }
    unmerged(&repo, "conflict");
    unmerged(&repo, "conflict-removed");
    for file in ["removed", "conflict-removed", "to-dir", "to-link", "link"] {
        std::fs::remove_file(repo.path(file)).unwrap();
    }
    for dir in ["to-file", "linked"] {
        std::fs::remove_dir_all(repo.path(dir)).unwrap();
    }
    symlink("changed", repo.path("link")).unwrap();
    symlink("same", repo.path("to-link")).unwrap();
    symlink("dir", repo.path("linked")).unwrap();
    // As long as before, so that only the contents tell.
    repo.write("changed", "CHANGED");
    repo.write("touched", "touched");
    let mode = PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(repo.path("mode"), mode).unwrap();
    for file in [
        "to-dir/x",
        "to-file",
        "dir/b",
        "dir/new",
        "dir/sub/new",
        "new",
        "new.o",
        "ignored/x",
        "ignored/y.o",
        "later",
        "sp ace",
    ] {
        repo.write(file, format!("new {file}"));
    }
    repo.write("empty", "");
    repo.write("tracked.o", "changed");
    repo.git(&["add", "-N", "later"]);
    repo
}

const SPECS: [&[&str]; 24] = [
    &["."],
    &["changed"],
    &["removed", "new"],
    &["dir"],
    &["dir/"],
    &["dir/sub", "later"],
    &["d*"],
    &["*.o"],
    &["mode", "touched", "same"],
    &["conflict"],
    &["conflict-removed"],
    &["to-dir"],
    &["to-file"],
    &["to-file/x"],
    &["to-link", "link"],
    &["linked"],
    &[":(glob)*"],
    &[":(icase)DIR/A"],
    &[":!dir"],
    &[".", ":!*e*"],
    &["assumed"],
    &["skipped"],
    &["skipped", "new"],
    &["sp ace", "empty"],
];

#[test]
fn staging_is_the_same_as_gits() {
    let repo = changed_repo("stage-same");
    for specs in SPECS {
        for options in [
            &[][..],
            &["-n"],
            &["-u", "-v"],
            &["-f", "-v"],
            &["-N", "-v"],
        ] {
            compare_stage(&repo, "", &[options, &["--"], specs].concat());
        }
    }
    for args in [
        &["-A"][..],
        &["-u"],
        &["-Av"],
        &["-An"],
        &["-un"],
        &["-A", "dir"],
        &[],
        &["-v"],
        &["tracked.o"],
        &["new.o"],
        &["new", "new.o"],
        &["ignored/x", "."],
        &["ignored"],
        &["missing"],
        &["new", "missing"],
        &["miss*"],
        &["-n", "missing"],
        &["linked/x"],
        &["../outside"],
        &[""],
        &["-u", "new"],
        &["-u", "dir/new", "."],
    ] {
        compare_stage(&repo, "", args);
    }
    for args in [
        &["."][..],
        &["-A"],
        &["-u"],
        &["-v", "a", "b", "../new"],
        &["sub", ":/new"],
        &[":!sub"],
    ] {
        compare_stage(&repo, "dir", args);
    }
    let errors = compare_stage(&repo, "", &["new", "ignored/x"]);
    assert!(errors.contains("\nignored\n"), "{errors}");
    let errors = compare_stage(&repo, "", &["new", "missing"]);
    assert!(errors.contains("fatal: pathspec 'missing' did not match any files"));
}

#[test]
fn unstaging_is_the_same_as_gits() {
    let repo = changed_repo("unstage-same");
    let check = || {
        for specs in SPECS {
            // Git does not complain about pathspecs that match nothing.
            let missing = specs.iter().any(|spec| {
                let args = [
                    "ls-files",
                    "--error-unmatch",
                    "--with-tree=HEAD",
                    "--",
                    spec,
                ];
                !repo.run("git", &args, b"").status.success()
            });
            if !missing {
                compare_unstage(&repo, "", specs);
            }
        }
        compare_unstage(&repo, "", &[]);
        compare_unstage(&repo, "dir", &[]);
        compare_unstage(&repo, "dir", &["."]);
        compare_unstage(&repo, "dir", &["a", "../changed"]);
    };
    check();
    repo.git(&["add", "-A"]);
    check();
    repo.git(&["rm", "-r", "-q", "-f", "--cached", "."]);
    check();
}

#[test]
fn attributes_choose_files() {
    let repo = Repo::new("stage-attributes");
    let attributes = "*.gen generated kind=code\ndir/*.txt -generated\n[attr]both generated b\n\
        same both\n";
    repo.write(".gitattributes", attributes);
    repo.write("dir/.gitattributes", "sub.gen !generated\n");
    let files = ["a.gen", "same", "dir/b.gen", "dir/b.txt", "dir/sub.gen"];
    for file in files {
        repo.write(file, file);
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "-m", "files"]);
    for file in ["a.gen", "dir/b.gen", "dir/b.txt", "new.gen", "dir/new.gen"] {
        repo.write(file, "changed");
    }
    std::fs::remove_file(repo.path("dir/sub.gen")).unwrap();
    repo.write("dir/new", "new");
    let specs: [&[&str]; 12] = [
        &[":(attr:generated)"],
        &[":(attr:-generated)"],
        &[":(attr:!generated)"],
        &[":(attr:kind=code)dir"],
        &[":(attr:generated b)"],
        &[":(attr:missing)"],
        &[":(attr:missing)*.gen"],
        &[":(attr:generated)*.gen", "dir/new"],
        &[".", ":(exclude,attr:generated)"],
        &[":(exclude,attr:kind=code)"],
        &[":(attr:builtin_objectmode=100755)"],
        &[":(attr:-)"],
    ];
    for specs in specs {
        for options in [&[][..], &["-n"], &["-u", "-v"], &["-N"]] {
            compare_stage(&repo, "", &[options, &["--"], specs].concat());
        }
    }
    compare_stage(&repo, "dir", &["-v", ":(attr:generated)."]);
    repo.git(&["add", "-A"]);
    for specs in &specs[..5] {
        // `ink unstage` complains if nothing matches.
        compare_unstage(&repo, "", specs);
    }
    compare_unstage(&repo, "", specs[8]);
    repo.git(&["rm", "-r", "-q", "-f", "--cached", "dir"]);
    compare_unstage(&repo, "", specs[0]);

    // Git asks for the attributes of a directory without tracked files, and
    // leaves it out.
    repo.write("untracked/x.gen", "x");
    let ours = repo.run(INK, &["stage", "-n", ":(attr:generated)untracked"], b"");
    assert_eq!(text(&ours.stdout), "add 'untracked/x.gen'\n");
    let exclude = ["stage", "-n", "untracked", ":(exclude,attr:generated)"];
    let ours = repo.run(INK, &exclude, b"");
    assert_eq!(text(&ours.stdout), "");
}

#[test]
fn unstaging_what_is_not_there_changes_nothing() {
    let repo = changed_repo("unstage-missing");
    let before = state(&repo);
    let text = repo.fail(&["unstage", "conflict", "missing", "new"], 1);
    assert_eq!(
        text,
        "error: pathspec 'missing' did not match any file(s) known to git\n\
         error: pathspec 'new' did not match any file(s) known to git\n"
    );
    assert_eq!(state(&repo), before);
    assert!(!repo.path(".git/index.lock").exists());
}

#[test]
fn new_repositories_work() {
    let repo = Repo::new("stage-unborn");
    let run = |args: &[&str]| -> Output {
        let output = repo.run(INK, args, b"");
        assert!(output.status.success(), "{args:?}: {output:?}");
        output
    };
    run(&["stage", "."]);
    run(&["unstage"]);
    repo.write("dir/a", "a");
    repo.write("b", "b");
    run(&["stage", "."]);
    assert_eq!(repo.git(&["ls-files"]), "b\ndir/a\n");
    compare_unstage(&repo, "", &["b"]);
    compare_unstage(&repo, "", &[]);
    run(&["unstage", "b"]);
    run(&["commit", "-m", "one"]);
    assert_eq!(repo.git(&["status", "--porcelain"]), "?? b\n");
    // A merge goes on after everything is unstaged.
    repo.write(".git/MERGE_HEAD", repo.git(&["rev-parse", "HEAD"]));
    run(&["stage", "b"]);
    run(&["unstage"]);
    assert!(repo.path(".git/MERGE_HEAD").exists());
}

#[test]
fn errors_can_be_ignored() {
    let repo = Repo::new("stage-errors");
    repo.write("a", "a");
    repo.write("b", "b");
    repo.write("c", "c");
    let set_mode = |mode| {
        let mode = PermissionsExt::from_mode(mode);
        std::fs::set_permissions(repo.path("b"), mode).unwrap();
    };
    set_mode(0);
    if std::fs::read(repo.path("b")).is_ok() {
        return; // Nothing stops root.
    }
    repo.git(&["update-index", "--index-version", "2"]);
    repo.git(&["add", "a"]);
    repo.git(&["rm", "-q", "--cached", "a"]);
    compare_stage(&repo, "", &["."]);
    compare_stage(&repo, "", &["--ignore-errors", "."]);
    for (key, value) in [("add.ignore-errors", "true"), ("add.ignoreErrors", "false")] {
        repo.git(&["config", key, value]);
        compare_stage(&repo, "", &["."]);
    }
}

#[test]
fn submodules_are_left_alone() {
    let repo = Repo::new("stage-submodules");
    let entry = format!("160000,{},module", "1".repeat(40));
    repo.write("file", "x");
    repo.git(&["add", "file"]);
    repo.git(&["commit", "-q", "-m", "x"]);
    repo.git(&["update-index", "--add", "--cacheinfo", &entry]);
    std::fs::create_dir(repo.path("module")).unwrap();
    compare_stage(&repo, "", &["."]);
    compare_stage(&repo, "", &["module"]);
    compare_stage(&repo, "", &["module/"]);
    compare_stage(&repo, "", &["module/x"]);
    compare_stage(&repo, "module", &["."]);
    compare_unstage(&repo, "", &["module"]);
    repo.write("module/x", "x");
    compare_stage(&repo, "", &["module/x"]);
    // One that is checked out is not supported.
    repo.git(&["init", "-q", "module"]);
    let text = repo.fail(&["stage", "."], 128);
    assert!(text.contains("submodules are not supported"), "{text}");
}

#[test]
fn what_is_not_ported_is_refused() {
    let repo = Repo::new("stage-refused");
    repo.write("file", "x");
    let refused = |reason: &str| {
        for args in [&["stage", "file"][..], &["unstage"]] {
            let text = repo.fail(args, 128);
            assert!(text.contains(reason), "{text}");
            assert_eq!(repo.git(&["ls-files"]), "");
        }
    };
    repo.write(".git/hooks/post-index-change", "#!/bin/sh\n");
    let hook = repo.path(".git/hooks/post-index-change");
    std::fs::set_permissions(hook, PermissionsExt::from_mode(0o755)).unwrap();
    refused("--no-hooks");
    let stage = ["stage", "--no-hooks", "file"];
    assert!(repo.run(INK, &stage, b"").status.success());
    let unstage = ["unstage", "--no-hooks"];
    assert!(repo.run(INK, &unstage, b"").status.success());
    std::fs::remove_file(repo.path(".git/hooks/post-index-change")).unwrap();
    repo.git(&["config", "core.sparseCheckout", "true"]);
    refused("core.sparseCheckout");
    repo.git(&["config", "--unset", "core.sparseCheckout"]);
    repo.write(".git/index.lock", "");
    refused("index.lock");
    std::fs::remove_file(repo.path(".git/index.lock")).unwrap();
    repo.write(".gitattributes", "file filter=lfs\n");
    let text = repo.fail(&["stage", "."], 128);
    assert!(text.contains("'lfs', which is not configured"), "{text}");
    assert_eq!(repo.git(&["ls-files"]), "");
}

#[test]
fn line_endings_are_converted() {
    let repo = Repo::new("stage-eol");
    repo.write(
        ".gitattributes",
        "*.txt text eol=crlf\n*.sh text eol=lf\n*.bin -text\n",
    );
    for name in ["a.txt", "a.sh", "a.bin", "a"] {
        repo.write(name, "one\r\ntwo\r\n");
        repo.write(&format!("lf/{name}"), "one\ntwo\n");
    }
    let warnings = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|line| line.starts_with("warning: "));
        lines.map(str::to_owned).collect()
    };
    let git_warnings = |args: &[&str]| {
        copy(&repo, ".git", "../saved-eol");
        let output = repo.run("git", args, b"");
        std::fs::remove_dir_all(repo.path(".git")).unwrap();
        std::fs::rename(repo.path("../saved-eol"), repo.path(".git")).unwrap();
        text(&output.stderr)
    };
    repo.git(&["commit", "-q", "--allow-empty", "-m", "root"]);
    repo.git(&["read-tree", "HEAD"]);
    for setting in ["false", "true", "input"] {
        repo.git(&["config", "core.autocrlf", setting]);
        let ours = compare_stage(&repo, "", &["."]);
        assert_eq!(warnings(&ours), warnings(&git_warnings(&["add", "."])));
        assert!(!ours.is_empty());
        compare_stage(&repo, "", &["-n", "."]);
    }
    let staged = repo.run(INK, &["stage", "."], b"");
    assert!(staged.status.success());
    repo.git(&["commit", "-q", "-m", "files"]);
    // Files that git would store unchanged are not listed.
    repo.write("a.txt", "one\ntwo\n");
    repo.write("a.sh", "changed\r\n");
    repo.git(&["add", "."]);
    compare_unstage(&repo, "", &[]);
}

#[test]
fn filters_run_as_in_git() {
    let repo = Repo::new("stage-filter");
    repo.write(".gitattributes", "*.up filter=up\n*.bad filter=bad\n");
    repo.git(&["config", "filter.up.clean", "tr a-z A-Z"]);
    repo.git(&["config", "filter.up.required", "true"]);
    repo.git(&["config", "filter.bad.clean", "false"]);
    repo.git(&["commit", "-q", "--allow-empty", "-m", "root"]);
    repo.git(&["read-tree", "HEAD"]);
    for name in ["a.up", "dir/b.up", "c.bad", "d"] {
        repo.write(name, "text\n");
    }
    let errors = compare_stage(&repo, "dir", &[":/"]);
    let expected = "warning: 'c.bad' is staged without its filter: ";
    assert!(errors.starts_with(expected), "{errors}");
    compare_stage(&repo, "", &["-n", "."]);
    // The program finds the repository, wherever `ink` was started.
    repo.git(&[
        "config",
        "filter.up.clean",
        "git rev-parse --absolute-git-dir",
    ]);
    compare_stage(&repo, "dir", &["b.up"]);
    let args = ["GIT_DIR=../.git", "GIT_WORK_TREE=..", INK, "stage", "b.up"];
    let output = repo.run_in("dir", "env", &args, b"");
    assert!(output.status.success(), "{output:?}");
    let stored = repo.git(&["cat-file", "blob", ":dir/b.up"]);
    assert_eq!(stored.trim_end(), repo.path(".git").display().to_string());

    repo.git(&["config", "filter.up.clean", "tr a-z A-Z"]);
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "-m", "files"]);
    repo.write("a.up", "Text\n");
    repo.write("dir/b.up", "changed\n");
    repo.git(&["add", "."]);
    compare_unstage(&repo, "", &[]);

    repo.git(&["config", "filter.up.clean", "exit 4"]);
    repo.write("a.up", "changed again\n");
    let error = repo.fail(&["stage", "."], 128);
    assert!(error.contains("a.up: clean filter 'up' failed"), "{error}");
}
