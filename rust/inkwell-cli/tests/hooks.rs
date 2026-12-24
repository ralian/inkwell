//! Hooks of `ink commit`, `ink stage` and `ink unstage`, which must run as
//! those of git do.
#![cfg(unix)]

mod common;

use std::process::{Command, Output};

use common::{INK, Repo};

const EVENTS: [&str; 7] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "post-index-change",
    "reference-transaction",
    "post-rewrite",
];

/// Records everything that a hook can see.
const RECORD: &str = "#!/bin/sh
{
    echo \"== $0 $*\"
    pwd
    env | grep -E '^GIT_(DIR|WORK_TREE|PREFIX|INDEX_FILE|EDITOR|AUTHOR_.*)=' | sort
    cat
    git diff --cached --name-status
} >>\"$HOME/log\"
echo out; echo err >&2
";

/// A repository with a file that is staged, and hooks that record.
fn repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.write(".git/info/exclude", "/saved*\n/log\n/seen\n");
    repo.stage("dir/file", "one\n");
    repo.git(&["commit", "-q", "-m", "root"]);
    repo.stage("dir/file", "two\n");
    for event in EVENTS {
        repo.write_script(&format!(".git/hooks/{event}"), RECORD);
    }
    repo
}

/// What the hooks have recorded. Git before 2.54 has no phase `preparing`. Git
/// also removes `AUTO_MERGE` after a commit, which `ink` never writes.
fn take_log(repo: &Repo, with_preparing: bool) -> String {
    let log = std::fs::read(repo.path("log")).unwrap_or_default();
    let _ = std::fs::remove_file(repo.path("log"));
    let log = String::from_utf8(log).unwrap();
    let runs = log.split("== ").skip(1);
    let is_kept = |run: &&str| {
        (with_preparing || !first_line(run).ends_with(" preparing"))
            && !run.contains(" AUTO_MERGE\n")
    };
    runs.filter(is_kept)
        .map(|run| format!("== {run}"))
        .collect()
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Whether git has hooks in the configuration and the phase `preparing`, as
/// the sources in `git/` do.
fn is_new_git(repo: &Repo) -> bool {
    let args = ["-c", "hook.a.command=true", "-c", "hook.a.event=pre-push"];
    let args = [&args[..], &["hook", "run", "pre-push"]].concat();
    repo.run("git", &args, b"").status.success()
}

fn copy(repo: &Repo, from: &str, to: &str) {
    let _ = std::fs::remove_dir_all(repo.path(to));
    let mut command = Command::new("cp");
    let status = command.arg("-a").args([repo.path(from), repo.path(to)]);
    assert!(status.status().unwrap().success());
}

/// Run both programs in the same state, and compare what the hooks saw and
/// what is left. Afterwards everything is as before. Returns the output of
/// `ink` and what its hooks recorded.
fn compare(repo: &Repo, dir: &str, ink: &[&str], git: &[&str]) -> (Output, String) {
    copy(repo, ".git", "saved");
    let run = |program: &str, args: &[&str]| {
        let output = repo.run_in(dir, program, args, b"");
        let log = std::fs::read(repo.path("log"));
        let log = String::from_utf8(log.unwrap_or_default()).unwrap();
        let has_preparing = log.contains(" preparing\n");
        let state = [
            repo.git(&["log", "--format=%H", "--all"]),
            repo.git(&["-c", "core.hooksPath=/dev/null", "status", "--porcelain"]),
            repo.git(&["reflog", "--format=%H %gs"]),
        ];
        assert!(!repo.path(".git/HEAD.lock").exists());
        assert!(!repo.path(".git/refs/heads/main.lock").exists());
        std::fs::remove_dir_all(repo.path(".git")).unwrap();
        copy(repo, "saved", ".git");
        (output, state, has_preparing)
    };
    let _ = std::fs::remove_file(repo.path("log"));
    let theirs = run("git", git);
    let their_log = take_log(repo, true);
    let ours = run(INK, ink);
    let our_log = std::fs::read_to_string(repo.path("log")).unwrap_or_default();
    let what = format!("{ink:?} in '{dir}': {:?} {:?}", ours.0, theirs.0);
    assert_eq!(ours.0.status.code(), theirs.0.status.code(), "{what}");
    assert_eq!(ours.1, theirs.1, "{what}");
    assert_eq!(take_log(repo, theirs.2), their_log, "{what}");
    (ours.0, our_log)
}

fn compare_commit(repo: &Repo, args: &[&str]) -> (Output, String) {
    let args = [&["commit"], args].concat();
    compare(repo, "", &args, &args)
}

#[test]
fn hooks_see_the_same_as_with_git() {
    let repo = repo("hooks-same");
    repo.set_editor("echo typed >\"$1\"");
    let (output, log) = compare_commit(&repo, &["-m", "x"]);
    // What hooks print goes to standard error.
    assert!(!String::from_utf8_lossy(&output.stdout).contains("out"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("out\nerr\n"));
    for event in EVENTS {
        let ran = log.contains(&format!("== .git/hooks/{event}"));
        assert_eq!(ran, event != "post-rewrite", "{log}");
    }
    let (_, log) = compare_commit(&repo, &["--amend", "-m", "x"]);
    assert!(log.contains("== .git/hooks/post-rewrite amend\n"), "{log}");
    compare_commit(&repo, &["--amend", "--no-edit"]);
    compare_commit(&repo, &["--amend"]);
    compare_commit(&repo, &[]);
    compare_commit(&repo, &["-n", "-m", "x"]);
    compare_commit(&repo, &["-F", "log"]);
    compare_commit(&repo, &["-m", ""]);
    let commit = ["commit", "-m", "x"];
    compare(&repo, "dir", &commit, &commit);
    repo.write("dir/file", "three\n");
    repo.write("new", "new\n");
    for (dir, args) in [
        ("", &["add", "."][..]),
        ("dir", &["add", "file"]),
        ("", &["add", "-n", "."]),
        // Nothing changes.
        ("", &["add", "-u", "log"]),
    ] {
        let ink = [&["stage"], &args[1..]].concat();
        compare(&repo, dir, &ink, args);
    }
    compare(&repo, "", &["unstage", "dir"], &["reset", "--", "dir"]);
    compare(&repo, "dir", &["unstage"], &["reset", "--", ":/"]);

    let (_, log) = {
        let _ = std::fs::remove_file(repo.path("log"));
        let output = repo.run(INK, &["commit", "-m", "x", "--no-hooks"], b"");
        assert!(output.status.success(), "{output:?}");
        (output, take_log(&repo, true))
    };
    assert_eq!(log, "");
}

#[test]
fn hooks_run_in_other_places() {
    let repo = repo("hooks-places");
    // The git directory is not where it usually is.
    std::fs::rename(repo.path(".git"), repo.path("saved.git")).unwrap();
    let git_dir = repo.path("saved.git");
    repo.write(".git", format!("gitdir: {}\n", git_dir.display()));
    let output = repo.run(INK, &["commit", "-m", "x"], b"");
    assert!(output.status.success(), "{output:?}");
    let log = take_log(&repo, true);
    let line = format!("GIT_DIR={}\n", git_dir.canonicalize().unwrap().display());
    assert!(log.contains(&line), "{log}");
    std::fs::remove_file(repo.path(".git")).unwrap();
    std::fs::rename(&git_dir, repo.path(".git")).unwrap();

    repo.git(&["config", "core.hooksPath", "my hooks"]);
    repo.write_script("my hooks/pre-commit", RECORD);
    let commit = ["commit", "--allow-empty", "-m", "x"];
    let (_, log) = compare(&repo, "dir", &commit, &commit);
    assert!(log.starts_with("== my hooks/pre-commit \n"), "{log}");
    // Git looks for this one in `PATH`.
    repo.git(&["config", "core.hooksPath", "."]);
    repo.write_script("pre-commit", RECORD);
    let _ = std::fs::remove_file(repo.path("log"));
    assert!(repo.run(INK, &commit, b"").status.success());
    let log = take_log(&repo, true);
    assert!(log.starts_with("== ./pre-commit \n"), "{log}");
}

#[test]
fn hooks_can_stop_a_commit() {
    let repo = repo("hooks-stop");
    repo.set_editor("echo typed >\"$1\"");
    for event in EVENTS {
        let file = format!(".git/hooks/{event}");
        let script = format!("{RECORD}[ \"$1\" = preparing ] || exit 3\n");
        repo.write_script(&file, &script);
        compare_commit(&repo, &["-m", "x"]);
        compare_commit(&repo, &[]);
        compare_commit(&repo, &["-n", "-m", "x"]);
        compare_commit(&repo, &["--amend", "--no-edit"]);
        repo.write_script(&file, RECORD);
    }
    // Refuse only once everything is locked.
    let file = ".git/hooks/reference-transaction";
    repo.write_script(file, &format!("{RECORD}[ \"$1\" != prepared ]\n"));
    let (output, log) = compare_commit(&repo, &["-m", "x"]);
    assert!(log.contains("reference-transaction aborted"), "{log}");
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    let reason = "in 'prepared' phase, update aborted by the reference-transaction hook";
    assert!(text.contains(reason), "{text}");
    // Refuse before that.
    repo.write_script(file, &format!("{RECORD}[ \"$1\" != preparing ]\n"));
    if is_new_git(&repo) {
        compare_commit(&repo, &["-m", "x"]);
    }
    let text = repo.fail(&["commit", "-m", "x"], 128);
    assert!(text.contains("in 'preparing' phase"), "{text}");
}

#[test]
fn hooks_can_change_a_commit() {
    let repo = repo("hooks-change");
    repo.set_editor("cp \"$1\" seen; echo typed >>\"$1\"");
    repo.write("other", "other\n");
    repo.write_script(".git/hooks/pre-commit", "#!/bin/sh\ngit add other\n");
    // How often the index is written depends on the time.
    std::fs::remove_file(repo.path(".git/hooks/post-index-change")).unwrap();
    let prepare = "#!/bin/sh\necho \"from $2\" | cat - \"$1\" >t; mv t \"$1\"\n";
    repo.write_script(".git/hooks/prepare-commit-msg", prepare);
    repo.write_script(".git/hooks/commit-msg", "#!/bin/sh\necho end >>\"$1\"\n");
    compare_commit(&repo, &["-m", "x"]);
    assert!(repo.run(INK, &["commit", "-m", "x"], b"").status.success());
    let show = ["show", "--name-only", "--format=%B"];
    let shown = "from message\nx\nend\n\n\ndir/file\nother\n";
    assert_eq!(repo.git(&show), shown);

    repo.stage("dir/file", "three\n");
    assert!(repo.run(INK, &["commit"], b"").status.success());
    assert!(repo.read("seen").starts_with("from \n"));
    assert!(repo.git(&show).starts_with("from\n"));
    // Everything can be left out of the message again.
    std::fs::remove_file(repo.path(".git/hooks/pre-commit")).unwrap();
    repo.write_script(".git/hooks/commit-msg", "#!/bin/sh\n: >\"$1\"\n");
    compare_commit(&repo, &["-m", "x", "--allow-empty"]);
}

#[test]
fn unusual_files_are_handled_as_by_git() {
    let repo = repo("hooks-files");
    let file = ".git/hooks/pre-commit";
    // Without `#!`, the shell runs it.
    repo.write_script(file, "echo \"$0\" >>\"$HOME/log\"\nexit 1\n");
    compare_commit(&repo, &["-m", "x"]);
    repo.write_script(file, "#!/nowhere/interpreter\n");
    let (output, _) = compare_commit(&repo, &["-m", "x"]);
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        text.contains("error: cannot run the pre-commit hook"),
        "{text}"
    );
    // It need not read its input.
    let script = "#!/bin/sh\nexec <&-\n";
    repo.write_script(".git/hooks/reference-transaction", script);
    repo.write_script(file, "#!/bin/sh\n");
    compare_commit(&repo, &["-m", "x"]);

    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    std::fs::set_permissions(repo.path(file), mode).unwrap();
    let hint = "hint: The '.git/hooks/pre-commit' hook was ignored because";
    let (output, _) = compare_commit(&repo, &["-m", "x"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains(hint));
    repo.git(&["config", "advice.ignoredHook", "false"]);
    let (output, _) = compare_commit(&repo, &["-m", "x"]);
    assert!(!String::from_utf8_lossy(&output.stderr).contains(hint));
}

#[test]
fn hooks_can_be_configured() {
    let repo = repo("hooks-config");
    let is_new_git = is_new_git(&repo);
    let check = |args: &[&str]| -> (Option<i32>, String) {
        if is_new_git {
            let (output, log) = compare_commit(&repo, args);
            return (output.status.code(), log);
        }
        copy(&repo, ".git", "saved");
        let _ = std::fs::remove_file(repo.path("log"));
        let output = repo.run(INK, &[&["commit"], args].concat(), b"");
        copy(&repo, "saved", ".git");
        (output.status.code(), take_log(&repo, true))
    };
    let set = |key: &str, value: &str| repo.git(&["config", "--add", key, value]);

    set("hook.lint.event", "commit-msg");
    let text = repo.fail(&["commit", "-m", "x"], 128);
    assert!(text.contains("hook.lint.command: "), "{text}");
    set(
        "hook.lint.command",
        "echo \"== lint\" \"$#\" >>\"$HOME/log\"; echo",
    );
    set("hook.first.event", "commit-msg");
    set(
        "hook.first.command",
        "echo '== first' >>\"$HOME/log\"; false",
    );
    let (status, log) = check(&["-m", "x"]);
    assert_eq!(status, Some(1));
    // All of them run, and the file comes last.
    let order = ["== lint", "== first", "== .git/hooks/commit-msg"];
    let places = order.map(|line| log.find(line).unwrap());
    assert!(places.is_sorted(), "{log}");
    let (status, _) = check(&["-n", "-m", "x"]);
    assert_eq!(status, Some(0));
    set("hook.first.enabled", "false");
    let (status, log) = check(&["-m", "x"]);
    assert_eq!(status, Some(0));
    assert!(log.contains("== lint") && !log.contains("== first"));
    set("hook.commit-msg.enabled", "false");
    let (status, log) = check(&["-m", "x"]);
    assert_eq!(status, Some(0));
    assert!(!log.contains("== lint") && !log.contains("commit-msg \n"));
    assert!(!log.contains("hooks/commit-msg"), "{log}");
}
