//! Tests of `ink commit`, which must do the same as `git commit`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const INK: &str = env!("CARGO_BIN_EXE_ink");

/// A scratch repository, removed when dropped.
struct Repo(PathBuf);

impl Repo {
    /// `name` must be unique among tests.
    fn new(name: &str) -> Self {
        let name = format!("ink-commit-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let repo = Self(root);
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    fn read(&self, name: &str) -> String {
        String::from_utf8_lossy(&std::fs::read(self.path(name)).unwrap()).into_owned()
    }

    /// Write a file and stage it.
    fn stage(&self, name: &str, data: &str) {
        self.write(name, data);
        self.git(&["add", name]);
    }

    /// Run a program in the repository, without the user's settings.
    fn run(&self, program: &str, args: &[&str], stdin: &[u8]) -> Output {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(&self.0)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "A U Thor")
            .env("GIT_AUTHOR_EMAIL", "author@example.com")
            .env("GIT_AUTHOR_DATE", "2005-04-07T22:13:13 -0330")
            .env("GIT_COMMITTER_NAME", "C O Mitter")
            .env("GIT_COMMITTER_EMAIL", "committer@example.com")
            .env("GIT_COMMITTER_DATE", "@1700000000 +0100")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(stdin);
        child.wait_with_output().unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.run("git", args, b"");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Run `ink`, which must fail with `status`, and return what it printed.
    fn fail(&self, args: &[&str], status: i32) -> String {
        let output = self.run(INK, args, b"");
        assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
        let text = [output.stdout, output.stderr].concat();
        String::from_utf8(text).unwrap()
    }

    /// Set the editor to a shell script that gets the file as `$1`.
    fn set_editor(&self, script: &str) {
        self.write(".git/editor.sh", script);
        let editor = format!("sh '{}'", self.path(".git/editor.sh").display());
        self.git(&["config", "core.editor", &editor]);
    }

    /// Everything that a commit changes.
    fn state(&self) -> [String; 4] {
        [
            self.git(&["rev-parse", "HEAD"]),
            self.git(&["reflog", "show", "--format=%H %gD %gs %gn", "HEAD"]),
            self.git(&["reflog", "show", "--format=%H %gs", "main"]),
            self.git(&["status", "--porcelain"]),
        ]
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Commit with both programs and compare. They run one after the other in the
/// same repository, which is reset in between.
fn compare(repo: &Repo, args: &[&str], stdin: &[u8]) {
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
    let first_line = |output: &Output| {
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.lines().next().map(str::to_owned)
    };
    // The summary is not converted from other encodings.
    let encoding = repo
        .run("git", &["config", "i18n.commitEncoding"], b"")
        .stdout;
    if theirs.status.success() && encoding != b"ISO-8859-1\n" {
        assert_eq!(first_line(&ours), first_line(&theirs), "{args:?}");
    }
    repo.git(&["fsck", "--strict"]);
}

#[test]
fn commits_are_the_same_as_gits() {
    let repo = Repo::new("same");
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
    let repo = Repo::new("settings");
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
    let repo = Repo::new("empty");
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
    let repo = Repo::new("editor");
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

#[test]
fn what_is_not_ported_is_refused() {
    let repo = Repo::new("refused");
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

    for (hook, option) in [("pre-commit", "--no-verify"), ("post-commit", "--no-hooks")] {
        let file = format!(".git/hooks/{hook}");
        repo.write(&file, "#!/bin/sh\n");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(repo.path(&file), mode).unwrap();
        refused(&["-m", "x"], option);
        if hook == "post-commit" {
            refused(&["-m", "x", "-n"], option);
        }
        std::fs::rename(repo.path(&file), repo.path(".git/hook")).unwrap();
        repo.git(&["config", "core.hooksPath", ".git/other"]);
        repo.write(&format!(".git/other/{hook}"), "");
        std::fs::rename(
            repo.path(".git/hook"),
            repo.path(&format!(".git/other/{hook}")),
        )
        .unwrap();
        refused(&["-m", "x"], option);
        std::fs::remove_dir_all(repo.path(".git/other")).unwrap();
        repo.git(&["config", "--unset", "core.hooksPath"]);
    }
    repo.git(&["config", "hook.lint.event", "pre-commit"]);
    refused(&["-m", "x"], "hook.lint.event");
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
}

#[test]
fn unmerged_files_are_refused() {
    let repo = Repo::new("unmerged");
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
