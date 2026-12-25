//! A repository to run `ink` and `git` in.
#![allow(dead_code)] // Not every test uses everything.

#[cfg(unix)]
pub mod terminal;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

pub const INK: &str = env!("CARGO_BIN_EXE_ink");

/// A scratch repository, removed when dropped.
pub struct Repo(PathBuf);

impl Repo {
    /// `name` must be unique among tests.
    pub fn new(name: &str) -> Self {
        let name = format!("ink-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let repo = Self(root);
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        String::from_utf8_lossy(&std::fs::read(self.path(name)).unwrap()).into_owned()
    }

    /// Write a file and stage it.
    pub fn stage(&self, name: &str, data: &str) {
        self.write(name, data);
        self.git(&["add", name]);
    }

    /// Run a program in the repository, without the user's settings.
    pub fn run(&self, program: &str, args: &[&str], stdin: &[u8]) -> Output {
        self.run_in("", program, args, stdin)
    }

    /// [`Self::run`] in a directory of the repository.
    pub fn run_in(&self, dir: &str, program: &str, args: &[&str], stdin: &[u8]) -> Output {
        let mut child = self
            .command(dir, program, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(stdin);
        child.wait_with_output().unwrap()
    }

    /// A program to run in a directory of the repository, without the user's
    /// settings.
    pub fn command(&self, dir: &str, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(self.path(dir))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "A U Thor")
            .env("GIT_AUTHOR_EMAIL", "author@example.com")
            .env("GIT_AUTHOR_DATE", "2005-04-07T22:13:13 -0330")
            .env("GIT_COMMITTER_NAME", "C O Mitter")
            .env("GIT_COMMITTER_EMAIL", "committer@example.com")
            .env("GIT_COMMITTER_DATE", "@1700000000 +0100");
        command
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = self.run("git", args, b"");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Run `ink`, which must fail with `status`, and return what it printed.
    pub fn fail(&self, args: &[&str], status: i32) -> String {
        let output = self.run(INK, args, b"");
        assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
        let text = [output.stdout, output.stderr].concat();
        String::from_utf8(text).unwrap()
    }

    /// Set the editor to a shell script that gets the file as `$1`.
    pub fn set_editor(&self, script: &str) {
        self.write(".git/editor.sh", script);
        let editor = format!("sh '{}'", self.path(".git/editor.sh").display());
        self.git(&["config", "core.editor", &editor]);
    }

    /// Write an executable file. No other test can have it open when it is
    /// run, as it could if this process wrote it.
    pub fn write_script(&self, name: &str, script: &str) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let write = "cat >\"$1\" && chmod +x \"$1\"";
        let args = ["-c", write, "sh", path.to_str().unwrap()];
        assert!(self.run("sh", &args, script.as_bytes()).status.success());
    }

    /// Everything that a commit changes.
    pub fn state(&self) -> [String; 4] {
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
