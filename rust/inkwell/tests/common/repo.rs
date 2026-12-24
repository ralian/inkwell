//! A scratch repository driven by the installed `git`, which is also the
//! object store of the code under test.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use inkwell::hash::{HashAlgo, ObjectId};
use inkwell::hex_ll::hex_to_bytes;
use inkwell::lockfile::LockRepository;
use inkwell::odb::{ObjectStore, ObjectType, OidPrefix};
use inkwell::read_cache::{HashedFile, IndexConfig, IndexFileOptions, IndexRepository, IndexState};
use inkwell::statinfo::Stat;
use inkwell::tempfile::SharedRepository;

/// Removed when dropped.
pub struct Repo {
    root: PathBuf,
    index: PathBuf,
    algo: HashAlgo,
    pub config: IndexConfig,
    /// More environment variables for `git`.
    pub env: Vec<(&'static str, String)>,
}

impl Repo {
    /// `git init` in a new directory. `name` must be unique among tests.
    pub fn new(name: &str, algo: HashAlgo) -> Self {
        let root = std::env::temp_dir().join(format!(
            "inkwell-{name}-{}-{}",
            algo.name(),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let repo = Self {
            index: root.join(".git/index"),
            root,
            algo,
            config: IndexConfig::default(),
            env: Vec::new(),
        };
        let format = format!("--object-format={}", algo.name());
        repo.git(&["init", "-q", "-b", "main", &format]);
        repo
    }

    pub fn index_path(&self) -> &Path {
        &self.index
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Write a file, creating its directories.
    pub fn write(&self, name: &str, data: &[u8]) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    /// Give a file an old time stamp, so that it is not racily clean.
    pub fn age(&self, name: &str) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        let file = std::fs::File::options()
            .write(true)
            .open(self.path(name))
            .unwrap();
        file.set_modified(time).unwrap();
    }

    /// Run git and return its output, whatever its exit status.
    pub fn try_git(&self, args: &[&str], stdin: &[u8]) -> Output {
        let mut child = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "A")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "A")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .envs(std::env::var_os("TZ").map(|zone| ("TZ", zone)))
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("git must be installed");
        // git may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(stdin);
        child.wait_with_output().unwrap()
    }

    /// Run git, which must succeed, and return what it printed.
    pub fn git(&self, args: &[&str]) -> String {
        self.git_stdin(args, b"")
    }

    pub fn git_stdin(&self, args: &[&str], stdin: &[u8]) -> String {
        let output = self.try_git(args, stdin);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {stderr}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    pub fn oid(&self, hex: &str) -> ObjectId {
        let mut oid = self.algo.null_oid();
        hex_to_bytes(&mut oid.hash[..self.algo.rawsz()], hex.as_bytes()).expect(hex);
        oid
    }

    fn output_oid(&self, args: &[&str], stdin: &[u8]) -> io::Result<ObjectId> {
        let output = self.try_git(args, stdin);
        if !output.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        Ok(self.oid(String::from_utf8_lossy(&output.stdout).trim_end()))
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[maybe_async::maybe_async(AFIT)]
impl ObjectStore for Repo {
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    async fn has_object(&self, oid: &ObjectId) -> io::Result<bool> {
        let output = self.try_git(&["cat-file", "-e", &oid.to_string()], b"");
        Ok(output.status.success())
    }

    async fn read_object(&self, oid: &ObjectId) -> io::Result<Option<(ObjectType, Vec<u8>)>> {
        let oid = oid.to_string();
        let kind = self.try_git(&["cat-file", "-t", &oid], b"");
        let kind = match kind.stdout.as_slice() {
            b"commit\n" => ObjectType::Commit,
            b"tree\n" => ObjectType::Tree,
            b"blob\n" => ObjectType::Blob,
            b"tag\n" => ObjectType::Tag,
            _ => return Ok(None),
        };
        let data = self.try_git(&["cat-file", kind.name(), &oid], b"").stdout;
        Ok(Some((kind, data)))
    }

    async fn find_prefix(&self, prefix: &OidPrefix) -> io::Result<Vec<ObjectId>> {
        let count = [
            "cat-file",
            "--batch-check=%(objectname)",
            "--batch-all-objects",
        ];
        let all = self.git(&count);
        let oids = all.lines().map(|hex| self.oid(hex));
        Ok(oids.filter(|oid| prefix.matches(oid)).collect())
    }

    async fn write_object(&self, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        self.output_oid(&["hash-object", "-w", "--stdin", "-t", kind.name()], data)
    }
}

#[maybe_async::maybe_async(AFIT)]
impl IndexRepository for Repo {
    fn index_config(&self) -> &IndexConfig {
        &self.config
    }

    fn worktree(&self) -> &Path {
        &self.root
    }

    async fn hash_file(
        &self,
        _index: &IndexState,
        path: &[u8],
        _stat: &Stat,
        options: IndexFileOptions,
    ) -> io::Result<HashedFile> {
        let path = std::str::from_utf8(path).unwrap();
        let write: &[&str] = if options.write_object { &["-w"] } else { &[] };
        let args = [&["hash-object"], write, &["--", path]].concat();
        self.output_oid(&args, b"").map(HashedFile::from)
    }

    async fn resolve_gitlink(&self, path: &[u8]) -> io::Result<Option<ObjectId>> {
        let path = std::str::from_utf8(path).unwrap();
        if !self.path(path).join(".git").exists() {
            return Ok(None);
        }
        self.output_oid(&["-C", path, "rev-parse", "HEAD"], b"")
            .map(Some)
    }
}

impl LockRepository for Repo {
    fn index_file(&self) -> &Path {
        &self.index
    }

    fn shared_repository(&self) -> SharedRepository {
        SharedRepository::Umask
    }

    fn lockfile_pid(&self) -> bool {
        false
    }
}
