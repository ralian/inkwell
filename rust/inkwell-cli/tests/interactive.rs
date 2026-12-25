//! Tests of `--interactive`, in a terminal.
#![cfg(unix)]

mod common;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;

use common::terminal::{self, Session};
use common::{INK, Repo};

const DOWN: &[u8] = b"\x1b[B";
const ENTER: &[u8] = b"\r";
const ESCAPE: &[u8] = b"\x1b";
const INTERRUPT: &[u8] = b"\x03";
const MARK: &[u8] = b"x";

const BRANCH: &str = "Switch to a branch";
const STAGE: &str = "Stage files";
const UNSTAGE: &str = "Unstage files";

/// Run `ink`. The terminal must be as before afterwards.
fn ink(repo: &Repo, args: &[&str], prompt: &str, keys: &[&[u8]]) -> Session {
    let session = terminal::run(repo.command("", INK, args), prompt, keys);
    assert!(session.is_restored, "{session:?}");
    assert!(session.shows_cursor(), "{session:?}");
    assert!(!repo.path(".git/index.lock").exists(), "{session:?}");
    session
}

fn status(repo: &Repo) -> String {
    repo.git(&["status", "--porcelain", "-uall"])
}

fn write_bytes(repo: &Repo, name: &[u8]) {
    std::fs::write(repo.path("").join(OsStr::from_bytes(name)), "new").unwrap();
}

/// A repository with the branches `alpha`, `beta` and `main`, which is checked
/// out.
fn with_branches(name: &str) -> Repo {
    let repo = Repo::new(name);
    repo.stage("file", "one");
    repo.git(&["commit", "-q", "-m", "one"]);
    repo.git(&["branch", "alpha"]);
    repo.git(&["branch", "beta"]);
    repo
}

#[test]
fn a_branch_is_chosen() {
    let repo = with_branches("pick-branch");
    let session = ink(&repo, &["switch", "-i"], BRANCH, &[DOWN, ENTER]);
    assert!(session.status.success(), "{session:?}");
    assert_eq!(repo.git(&["branch", "--show-current"]), "beta\n");
    // The current branch is not in the list.
    let keys = [b"/", &b"main"[..], ENTER, ENTER];
    let session = ink(&repo, &["switch", "-i"], BRANCH, &keys);
    assert!(session.status.success(), "{session:?}");
    assert!(!session.output.contains("beta"), "{session:?}");
    assert_eq!(repo.git(&["branch", "--show-current"]), "main\n");
}

#[test]
fn switch_without_a_branch_shows_the_list() {
    let repo = with_branches("pick-default");
    let session = ink(&repo, &["switch"], BRANCH, &[DOWN, ENTER]);
    assert!(session.status.success(), "{session:?}");
    assert_eq!(repo.git(&["branch", "--show-current"]), "beta\n");
    // These say what to do without a branch.
    let session = ink(&repo, &["switch", "-c", "new"], "Switched to a new", &[]);
    assert!(!session.output.contains(BRANCH), "{session:?}");
    let session = ink(&repo, &["switch", "-d"], "", &[]);
    assert!(session.status.success(), "{session:?}");
    assert!(!session.output.contains(BRANCH), "{session:?}");
    assert_eq!(repo.git(&["branch", "--show-current"]), "");
    // Without a terminal nothing is asked.
    let error = repo.fail(&["switch"], 128);
    assert_eq!(error, "fatal: missing branch or commit argument\n");
}

#[test]
fn there_may_be_nothing_to_choose() {
    let repo = Repo::new("pick-nothing");
    repo.stage("file", "one");
    repo.git(&["commit", "-q", "-m", "one"]);
    for (command, message) in [
        ("switch", "There is no other branch."),
        ("stage", "Nothing staged."),
        ("unstage", "Nothing unstaged."),
    ] {
        let session = ink(&repo, &[command, "-i"], message, &[]);
        assert!(session.status.success(), "{session:?}");
    }
}

#[test]
fn canceling_changes_nothing() {
    let repo = with_branches("pick-cancel");
    repo.stage("staged", "new");
    repo.write("file", "two");
    let before = (repo.state(), repo.git(&["branch", "--show-current"]));
    for (command, prompt) in [("switch", BRANCH), ("stage", STAGE), ("unstage", UNSTAGE)] {
        for key in [ESCAPE, INTERRUPT] {
            let session = ink(&repo, &[command, "-i"], prompt, &[MARK, key]);
            assert_eq!(session.status.code(), Some(1), "{session:?}");
            assert!(session.output.contains("Cancelled"), "{session:?}");
            let after = (repo.state(), repo.git(&["branch", "--show-current"]));
            assert_eq!(after, before);
        }
        if command != "switch" {
            // Nothing is marked, which must not mean everything.
            let session = ink(&repo, &[command, "-i"], prompt, &[ENTER]);
            assert!(session.status.success(), "{session:?}");
            assert_eq!(repo.state(), before.0);
        }
    }
}

#[test]
fn the_interrupt_key_works_after_the_list() {
    let repo = with_branches("pick-interrupt");
    repo.write_script(
        ".git/hooks/post-checkout",
        "#!/bin/sh\necho waiting\nsleep 5\n",
    );
    let command = repo.command("", INK, &["switch", "-i"]);
    let session = terminal::run(command, BRANCH, &[ENTER, INTERRUPT]);
    assert!(session.output.contains("waiting"), "{session:?}");
    assert_eq!(session.status.signal(), Some(libc::SIGINT), "{session:?}");
}

#[test]
fn a_terminal_is_needed() {
    let repo = with_branches("pick-pipe");
    repo.write("file", "two");
    for command in ["switch", "stage", "unstage"] {
        let error = repo.fail(&[command, "-i"], 128);
        assert_eq!(error, "fatal: --interactive needs a terminal\n");
    }
}

#[test]
fn files_are_chosen() {
    let repo = Repo::new("pick-files");
    for file in ["a", "b", "c", "touched"] {
        repo.stage(file, "one");
    }
    repo.git(&["commit", "-q", "-m", "one"]);
    repo.write("a", "other");
    std::fs::remove_file(repo.path("b")).unwrap();
    repo.write("c", "other");
    repo.write("new", "new");
    repo.write("touched", "one");
    let keys = [DOWN, MARK, DOWN, DOWN, MARK, ENTER];
    let session = ink(&repo, &["stage", "-i"], STAGE, &keys);
    assert!(session.status.success(), "{session:?}");
    assert!(!session.output.contains("touched"), "{session:?}");
    assert_eq!(status(&repo), " M a\nD  b\n M c\nA  new\n");

    let session = ink(&repo, &["unstage", "-i"], UNSTAGE, &[MARK, ENTER]);
    assert!(session.status.success(), "{session:?}");
    assert_eq!(status(&repo), " M a\n D b\n M c\nA  new\n");

    // Pathspecs limit the list.
    let session = ink(&repo, &["stage", "-i", "c"], STAGE, &[MARK, ENTER]);
    assert!(session.status.success(), "{session:?}");
    assert_eq!(status(&repo), " M a\n D b\nM  c\nA  new\n");
}

#[test]
fn only_the_chosen_file_is_staged() {
    let repo = Repo::new("pick-replaced");
    repo.stage("a", "one");
    repo.stage("dir/file", "one");
    repo.git(&["commit", "-q", "-m", "one"]);
    std::fs::remove_file(repo.path("a")).unwrap();
    repo.write("a/b", "new");
    std::fs::rename(repo.path("dir"), repo.path("moved")).unwrap();
    std::os::unix::fs::symlink("moved", repo.path("dir")).unwrap();
    // `a`, `a/b`, `dir`, `dir/file`, `moved/file`
    let keys = [MARK, DOWN, DOWN, DOWN, MARK, ENTER];
    let session = ink(&repo, &["stage", "-i"], STAGE, &keys);
    assert!(session.status.success(), "{session:?}");
    assert_eq!(
        status(&repo),
        "D  a\nD  dir/file\n?? a/b\n?? dir\n?? moved/file\n"
    );
}

#[test]
fn names_are_taken_literally() {
    let repo = Repo::new("pick-names");
    repo.stage("file", "one");
    repo.git(&["commit", "-q", "-m", "one"]);
    let names: [&[u8]; 6] = [
        b"*",
        b":(top)x",
        b"a b",
        b"line\nbreak",
        b"other",
        b"\x1b[2J\xff",
    ];
    for name in names {
        write_bytes(&repo, name);
    }
    let staged = || {
        repo.run("git", &["diff", "--cached", "--name-only", "-z"], b"")
            .stdout
    };
    let mut sorted = names.to_vec();
    sorted.sort();
    for (at, name) in sorted.iter().enumerate() {
        let down = std::iter::repeat_n(DOWN, at);
        let keys: Vec<_> = down.chain([MARK, ENTER]).collect();
        let session = ink(&repo, &["stage", "-i"], STAGE, &keys);
        assert!(!session.output.contains("\x1b[2J"), "{session:?}");
        assert_eq!(staged(), [name, &b"\0"[..]].concat(), "{session:?}");
        // With all of them staged, only the chosen one is taken out.
        repo.git(&["add", "-A"]);
        let session = ink(&repo, &["unstage", "-i"], UNSTAGE, &keys);
        assert!(session.status.success(), "{session:?}");
        let left = staged();
        let left: Vec<_> = left
            .split(|&byte| byte == 0)
            .filter(|name| !name.is_empty())
            .collect();
        let expected: Vec<_> = sorted
            .iter()
            .filter(|other| *other != name)
            .copied()
            .collect();
        assert_eq!(left, expected);
        repo.git(&["reset", "-q"]);
    }
}
