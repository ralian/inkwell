//! Tests of `ink commit`, which must do the same as `git commit`.
#![cfg(unix)]

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::{INK, Repo};

/// Commit with both programs and compare. They run one after the other in the
/// same repository, which is reset in between.
fn compare(repo: &Repo, args: &[&str], stdin: &[u8]) -> Output {
    let output = compare_only(repo, args, stdin);
    repo.git(&["fsck", "--strict"]);
    output
}

/// [`compare`] in a repository that may contain damaged commits. Returns what
/// `ink` printed.
fn compare_only(repo: &Repo, args: &[&str], stdin: &[u8]) -> Output {
    let args = [&["commit"], args].concat();
    let backup = |name: &str| repo.path(name);
    let copy = |from: &Path, to: &Path| {
        let _ = std::fs::remove_dir_all(to);
        let status = Command::new("cp").arg("-a").args([from, to]).status();
        assert!(status.unwrap().success());
    };
    copy(&backup(".git"), &backup("saved"));
    let theirs = repo.run("git", &args, stdin);
    let their_state = theirs.status.success().then(|| repo.state());
    let their_message = repo.read(".git/COMMIT_EDITMSG");
    copy(&backup("saved"), &backup(".git"));
    std::fs::remove_dir_all(backup("saved")).unwrap();

    let ours = repo.run(INK, &args, stdin);
    assert_eq!(
        ours.status.code(),
        theirs.status.code(),
        "{args:?}: {ours:?} {theirs:?}"
    );
    if let Some(theirs) = their_state {
        let commit = |oid: &str| repo.git(&["cat-file", "commit", oid.trim_end()]);
        let ours = repo.state();
        assert_eq!(ours, theirs, "{args:?}: {}", commit(&ours[0]));
    }
    if !their_message.contains("Please enter") && !their_message.contains(">8") {
        assert_eq!(repo.read(".git/COMMIT_EDITMSG"), their_message, "{args:?}");
    }
    // Without the statistics.
    let summary = |output: &Output| {
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
        let starts = ["[", " Author: ", " Date: "];
        lines.retain(|line| starts.iter().any(|start| line.starts_with(start)));
        lines
    };
    // The summary is not converted from other encodings.
    let encoding = repo
        .run("git", &["config", "i18n.commitEncoding"], b"")
        .stdout;
    if theirs.status.success() && encoding != b"ISO-8859-1\n" {
        assert_eq!(summary(&ours), summary(&theirs), "{args:?}");
    }
    ours
}

#[test]
fn commits_are_the_same_as_gits() {
    let repo = Repo::new("commit-same");
    repo.write(".git/info/exclude", "saved\n*.txt\n");
    repo.stage("dir/file", "one\n");
    compare(&repo, &["-m", "first"], b"");
    let cases: [(&[&str], &[u8]); 14] = [
        (&["-m", "subject", "-m", "body\n\n\n", "-m", " # end "], b""),
        (&["-m", "two\nlines  \n\n\nbody"], b""),
        (&["-m", "#1 is fixed", "--cleanup=strip", "-m", "x"], b""),
        (&["-m", "  kept \n\n\n", "--cleanup=verbatim"], b""),
        (
            &[
                "-m",
                "a\n# ------------------------ >8 ------------------------\nb",
                "--cleanup=scissors",
            ],
            b"",
        ),
        (&["-F", "-"], b"\n\nfrom input\n#comment"),
        (&["-F", "-"], b"caf\xe9 \xc3\xa9\n"),
        (&["-F", "message.txt", "-q"], b""),
        (&["-m", ""], b""),
        (&["-m", "\n \n", "-m", "Signed-off-by: A <a>"], b""),
        (&["-m", "", "--allow-empty-message"], b""),
        (&["-m", "x", "--cleanup=other"], b""),
        (&["-F", "missing.txt"], b""),
        (&["-F", "-"], b"nul \0 byte"),
    ];
    repo.write("message.txt", "from a file\r\n\r\nbody\r\n");
    for (i, (args, stdin)) in cases.into_iter().enumerate() {
        repo.stage("dir/file", &format!("{i}\n"));
        repo.write("dir/file", format!("{i}, not staged\n"));
        compare(&repo, args, stdin);
    }
}

#[test]
fn settings_are_followed() {
    let repo = Repo::new("commit-settings");
    repo.write(".git/info/exclude", "saved\n");
    for (i, (key, value)) in [
        ("i18n.commitEncoding", "ISO-8859-1"),
        ("i18n.commitEncoding", "UTF8"),
        ("commit.cleanup", "strip"),
        ("core.commentChar", "x"),
        ("core.commentString", "//"),
        ("core.abbrev", "12"),
        ("core.logAllRefUpdates", "false"),
    ]
    .into_iter()
    .enumerate()
    {
        repo.git(&["config", key, value]);
        repo.stage("file", &i.to_string());
        compare(&repo, &["-F", "-"], b"caf\xe9\n#a\nxb\n//c\n");
    }
}

#[test]
fn empty_commits_need_an_option() {
    let repo = Repo::new("commit-empty");
    repo.write(".git/info/exclude", "saved\n");
    let text = repo.fail(&["commit", "-m", "x"], 1);
    assert!(text.contains("nothing to commit"), "{text}");
    compare(&repo, &["-m", "root", "--allow-empty"], b"");
    repo.fail(&["commit", "-m", "x"], 1);
    compare(&repo, &["-m", "x", "--allow-empty"], b"");
    repo.git(&["checkout", "-q", "--detach"]);
    repo.stage("file", "");
    compare(&repo, &["-m", "detached"], b"");
    // Removing everything is a change.
    repo.git(&["rm", "-q", "file"]);
    compare(&repo, &["-m", "removed"], b"");
}

#[test]
fn the_editor_gets_the_message() {
    let repo = Repo::new("commit-editor");
    repo.write(".git/info/exclude", "saved\nseen\n");
    repo.git(&["commit", "-q", "--allow-empty", "-m", "root"]);
    for (i, (script, args)) in [
        (
            "printf 'typed\\n\\n#comment\\n' | cat - \"$1\" >t; mv t \"$1\"",
            &[][..],
        ),
        (
            "printf 'typed\\n#comment\\n' | cat - \"$1\" >t; mv t \"$1\"",
            &["--cleanup=scissors"],
        ),
        (
            "echo typed >\"$1\"; echo '#kept' >>\"$1\"",
            &["--cleanup=whitespace"],
        ),
        ("true", &[]),
        ("test -n \"$GIT_INDEX_FILE\" && echo x >\"$1\"", &[]),
        ("exit 1", &[]),
    ]
    .into_iter()
    .enumerate()
    {
        repo.stage("dir/file", &i.to_string());
        repo.set_editor(script);
        compare(&repo, args, b"");
    }

    repo.stage("dir/file", "last");
    repo.set_editor("cp \"$1\" seen; echo done >\"$1\"");
    assert!(repo.run(INK, &["commit"], b"").status.success());
    assert_eq!(
        repo.read("seen"),
        "\n# Please enter the commit message for your changes. Lines starting\n\
         # with '#' will be ignored, and an empty message aborts the commit.\n\
         #\n# On branch main\n"
    );
}

/// Store a commit that git would not make, and point `HEAD` to it.
fn set_head(repo: &Repo, commit: &[u8]) {
    let args = [
        "hash-object",
        "-t",
        "commit",
        "-w",
        "--literally",
        "--stdin",
    ];
    let output = repo.run("git", &args, commit);
    assert!(output.status.success(), "{output:?}");
    let oid = String::from_utf8(output.stdout).unwrap();
    repo.git(&["update-ref", "HEAD", oid.trim_end()]);
}

#[test]
fn commits_are_amended_as_by_git() {
    let repo = Repo::new("commit-amend");
    repo.write(".git/info/exclude", "saved\n");
    let text = repo.fail(&["commit", "--amend", "-m", "x"], 128);
    assert!(text.contains("nothing to amend"), "{text}");

    let author = "--author=Some Body <some@body>";
    let date = "--date=2008-02-14 20:30:45 -0530";
    let message = "\n  subject \n\n\n#1 body\n";
    repo.stage("file", "one\n");
    let commit = ["commit", "-q", "--cleanup=verbatim", author, date, "-m"];
    repo.git(&[&commit[..], &[message]].concat());
    let cases: [&[&str]; 7] = [
        &["--amend", "--no-edit"],
        &["--amend", "--no-edit", "--cleanup=verbatim"],
        &["--amend", "--no-edit", "--cleanup=strip"],
        &["--amend", "-m", "new", "-q"],
        &["--amend", "-F", "-"],
        &["--amend", "-m", ""],
        // The message is empty without --amend.
        &["--no-edit"],
    ];
    // The first commit, and then another.
    for i in 0..2 {
        for (j, args) in cases.into_iter().enumerate() {
            repo.stage("dir/file", &format!("{i} {j}\n"));
            compare(&repo, args, b"from input\n");
            repo.git(&["commit", "-q", "--amend", "-m", "x", author, date]);
        }
        repo.stage("file", &format!("{i}\n"));
        repo.git(&[&commit[..], &[message]].concat());
    }
    let output = compare(&repo, &["--amend", "--no-edit"], b"");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("\n Date: Thu Feb 14 20:30:45 2008 -0530\n"),
        "{text}"
    );

    // Back to the parent.
    repo.stage("file", "0\n");
    let text = repo.fail(&["commit", "--amend", "--no-edit"], 1);
    assert!(text.contains("would make\nit empty"), "{text}");
    compare(&repo, &["--amend", "--no-edit"], b"");
    compare(&repo, &["--amend", "--no-edit", "--allow-empty"], b"");

    repo.git(&["checkout", "-q", "--detach"]);
    compare(&repo, &["--amend", "--no-edit", "--allow-empty"], b"");
}

#[test]
fn other_headers_are_kept_by_amending() {
    let repo = Repo::new("commit-amend-headers");
    repo.write(".git/info/exclude", "saved\n");
    for name in ["one", "two"] {
        repo.stage(name, "");
        repo.git(&["commit", "-q", "-m", name]);
    }
    let tree = repo.git(&["rev-parse", "HEAD^{tree}"]);
    let parents = repo.git(&["log", "--format=parent %H"]);
    let headers = format!("tree {tree}{parents}");
    let committer = "committer C <c@x> 5 +0000\n";
    let more = "mergetag object x\n type commit\n \n text\ngpgsig a\n b\nother  x \n y\n";
    // A merge may have the tree of a parent.
    for author in [
        "A <a@x> 1200000000 -0330",
        "A B  <a@x> 1200000000 +0000",
        "A <a@x>",
        "A <a@x> 1200000000",
        "A <a@x>  1200000000+0100",
        "A <a@x> x +0100",
        "A <a@x> 1200000000 +99999",
        "A <a@x> 99999999999999999999 +0100",
        "A <a@x> b> 7 +0100",
        "A <> 1200000000 -0000",
        " .A; <<a@x> 1200000000 +0545",
        " <a@x> 1200000000 +0100",
        ";; <a@x> 1200000000 +0100",
        "A a@x 1200000000 +0100",
        "",
    ] {
        let commit = format!("{headers}author {author}\n{committer}{more}\n \n\n message\n");
        set_head(&repo, commit.as_bytes());
        compare_only(&repo, &["--amend", "--no-edit"], b"");
    }
    let commit = format!("{headers}author A <a@x> 5 +0000\n{committer}{more}\nx\n");
    set_head(&repo, commit.as_bytes());
    let output = repo.run(INK, &["commit", "--amend", "--no-edit"], b"");
    assert!(output.status.success(), "{output:?}");
    let amended = repo.git(&["cat-file", "commit", "HEAD"]);
    let kept = "+0100\nmergetag object x\n type commit\n \n text\nother  x \n y\n\nx\n";
    assert!(amended.ends_with(kept), "{amended}");
}

#[test]
fn encodings_are_not_converted_by_amending() {
    let repo = Repo::new("commit-amend-encoding");
    repo.write(".git/info/exclude", "saved\n");
    repo.stage("file", "one");
    let latin1 = ["-c", "i18n.commitEncoding=latin1", "commit", "-q"];
    let args = [&latin1[..], &["--allow-empty", "-F", "-"]].concat();
    let commit = |message: &[u8]| assert!(repo.run("git", &args, message).status.success());

    commit(b"plain");
    compare(&repo, &["--amend", "--no-edit"], b"");
    commit(b"caf\xe9");
    compare(&repo, &["--amend", "-m", "x", "--allow-empty"], b"");
    commit(b"caf\xe9");
    let text = repo.fail(&["commit", "--amend", "--no-edit"], 128);
    assert!(
        text.contains("is in latin1, and converting it to UTF-8"),
        "{text}"
    );
    repo.git(&["config", "i18n.commitEncoding", "latin1"]);
    compare(&repo, &["--amend", "--no-edit", "--allow-empty"], b"");
    // Without a header it is UTF-8, even if it is not.
    repo.git(&["config", "i18n.commitEncoding", "utf-8"]);
    let tree = repo.git(&["rev-parse", "HEAD^{tree}"]);
    let start = format!("tree {tree}author A <a@x> 5 +0000\ncommitter C <c@x> 5 +0000\n\n");
    set_head(&repo, &[start.as_bytes(), b"caf\xe9\n"].concat());
    compare(&repo, &["--amend", "--no-edit"], b"");
}

#[test]
fn the_boundary_of_a_shallow_clone_loses_its_parents() {
    let source = Repo::new("commit-amend-source");
    for message in ["one", "two"] {
        source.stage("file", message);
        source.git(&["commit", "-q", "-m", message]);
    }
    let repo = Repo::new("commit-amend-shallow");
    repo.write(".git/info/exclude", "saved\n");
    let url = format!("file://{}", source.path("").display());
    repo.git(&["fetch", "-q", "--depth=1", &url, "main"]);
    repo.git(&["reset", "-q", "--hard", "FETCH_HEAD"]);
    compare(&repo, &["--amend", "--no-edit"], b"");
    assert_eq!(repo.git(&["log", "--format=%P"]), "\n");
}

#[test]
fn the_editor_gets_the_message_to_amend() {
    let repo = Repo::new("commit-amend-editor");
    repo.write(".git/info/exclude", "saved\nseen\n");
    repo.stage("file", "x");
    let date = "--date=2008-02-14 20:30:45 -0530";
    let commit = [
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "old\n\n#1 body",
        date,
    ];
    for (script, args) in [
        ("true", &["--amend"][..]),
        ("echo more >>\"$1\"", &["--amend", "--cleanup=scissors"]),
        ("echo new >\"$1\"", &["--amend"]),
        (": >\"$1\"", &["--amend"]),
        ("exit 1", &["--amend", "--no-edit"]),
        ("exit 1", &["--amend"]),
    ] {
        repo.git(&commit);
        repo.set_editor(script);
        compare(&repo, &[args, &["--allow-empty"]].concat(), b"");
    }
    repo.git(&commit);
    repo.set_editor("cp \"$1\" seen");
    let args = ["commit", "--amend", "--allow-empty"];
    repo.git(&args);
    let theirs = repo.read("seen");
    repo.git(&commit);
    assert!(repo.run(INK, &args, b"").status.success());
    let hints = "\n# Please enter the commit message for your changes. Lines starting\n\
                 # with '#' will be ignored, and an empty message aborts the commit.\n\
                 #\n# Date:      Thu Feb 14 20:30:45 2008 -0530\n#\n# On branch main\n";
    assert_eq!(repo.read("seen"), format!("old\n\n#1 body\n{hints}"));
    assert!(
        theirs.contains("# Date:      Thu Feb 14 20:30:45 2008 -0530\n#\n# On"),
        "{theirs}"
    );
    repo.git(&["config", "core.commentChar", "auto"]);
    repo.git(&commit);
    let text = repo.fail(&args, 128);
    assert!(text.contains("core.commentChar=auto"), "{text}");
}

#[test]
fn what_is_not_ported_is_refused() {
    let repo = Repo::new("commit-refused");
    repo.stage("file", "one");
    let refused = |args: &[&str], reason: &str| {
        let text = repo.fail(&[&["commit"], args].concat(), 128);
        assert!(text.contains(reason), "{text}");
        assert!(
            !repo
                .run("git", &["rev-parse", "-q", "--verify", "HEAD"], b"")
                .status
                .success()
        );
    };

    repo.git(&["config", "commit.gpgSign", "true"]);
    refused(&["-m", "x", "-n"], "--no-gpg-sign");
    repo.git(&["config", "commit.template", "file"]);
    refused(&["--no-gpg-sign", "-n"], "commit.template");
    for file in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "SQUASH_MSG"] {
        repo.write(&format!(".git/{file}"), "");
        refused(&["-m", "x", "-n", "--no-gpg-sign"], file);
        std::fs::remove_file(repo.path(&format!(".git/{file}"))).unwrap();
    }
    let output = repo.run(INK, &["commit", "-m", "x", "-n", "--no-gpg-sign"], b"");
    assert!(output.status.success(), "{output:?}");

    let amend = [
        "commit",
        "--amend",
        "-m",
        "y",
        "--allow-empty",
        "--no-gpg-sign",
    ];
    repo.write(".git/MERGE_HEAD", "");
    let text = repo.fail(&amend, 128);
    assert!(text.contains("MERGE_HEAD exists: amending"), "{text}");
    std::fs::remove_file(repo.path(".git/MERGE_HEAD")).unwrap();
    // Notes are only in the way if there are some.
    repo.git(&["config", "notes.rewriteRef", "refs/notes/*"]);
    assert!(repo.run(INK, &amend, b"").status.success());
    repo.git(&["notes", "add", "-m", "note"]);
    let text = repo.fail(&amend, 128);
    assert!(text.contains("notes.rewrite.amend"), "{text}");
    repo.git(&["config", "notes.rewrite.amend", "false"]);
    assert!(repo.run(INK, &amend, b"").status.success());
}

#[test]
fn unmerged_files_are_refused() {
    let repo = Repo::new("commit-unmerged");
    let blob = repo
        .run("git", &["hash-object", "-w", "--stdin"], b"x")
        .stdout;
    let blob = String::from_utf8(blob).unwrap();
    let entry = format!("100644 {} 1\tfile\n", blob.trim_end());
    repo.run("git", &["update-index", "--index-info"], entry.as_bytes());
    let text = repo.fail(&["commit", "-m", "x"], 128);
    assert!(text.contains("unmerged files.\nU\tfile"), "{text}");
    assert!(!repo.path(".git/index.lock").exists());
}
