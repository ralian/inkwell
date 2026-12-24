//! Attributes and line endings against the installed `git check-attr` and
//! `git add`. Each test runs blocking under `sync` and on tokio under
//! `async`.

mod common;

use std::collections::BTreeSet;
use std::ffi::OsString;

use common::repo::Repo;
use inkwell::attr::AttrState;
use inkwell::hash::HashAlgo;
use inkwell::lockfile::LockRepository;
use inkwell::read_cache::{AddFileOptions, IndexState, ReadOptions};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> (Repository, IndexState) {
    let home = git.path("").into_os_string();
    let var = |name: &str| match name {
        "HOME" => Some(home.clone()),
        "GIT_CONFIG_NOSYSTEM" | "GIT_ATTR_NOSYSTEM" => Some(OsString::from("1")),
        _ => None,
    };
    let env = SetupEnv::from_vars(var).unwrap();
    let found = Discovered::find(&git.path(""), &env).await.unwrap();
    let repo = found.open().await.unwrap();
    let options = ReadOptions::default();
    let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options).await;
    (repo, index.unwrap())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const PATHS: [&str; 14] = [
    "a",
    "a.txt",
    "b/a",
    "b/a.txt",
    "b/c/a.txt",
    "b/c/x y",
    "!a",
    "#a",
    "\"q",
    "tab\ta",
    "A.TXT",
    "a.bin",
    "b/a.bin",
    "b/c/d/e",
];

/// Compare the attributes of all of [`PATHS`].
#[maybe_async::maybe_async]
async fn compare_attributes(git: &Repo, what: &str) {
    let input = PATHS.map(|path| format!("{path}\0")).concat();
    let output = git.git_stdin(&["check-attr", "-z", "--stdin", "-a"], input.as_bytes());
    let fields: Vec<_> = output.split_terminator('\0').collect();
    let theirs: BTreeSet<_> = fields.chunks(3).map(|line| line.join(" ")).collect();
    let (repo, index) = open(git).await;
    let mut ours = BTreeSet::new();
    for path in PATHS {
        let attributes = repo.attributes(&index, path.as_bytes()).await.unwrap();
        ours.extend(attributes.iter().map(|(name, state)| {
            let state = match state {
                AttrState::Set => "set".into(),
                AttrState::Unset => "unset".into(),
                AttrState::Value(value) => text(value),
                AttrState::Unspecified => unreachable!(),
            };
            format!("{path} {} {state}", text(name))
        }));
    }
    assert_eq!(ours, theirs, "{what:?}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn lines_are_read_as_by_git() {
    let git = Repo::new("convert-lines", HashAlgo::Sha1);
    let long = |len: usize| format!("* x={}\n", "y".repeat(len - 5));
    for (i, lines) in [
        "* text",
        "*.txt text=auto eol=lf",
        "a text -diff !merge x=y=z =a",
        "*.txt text\n*.txt -text",
        "*.txt text\nb/*.txt !text",
        "/a x",
        "b/ x",
        "b/** x",
        "b/a* x\n**/c/** y",
        "c/a.txt x",
        "*.bin binary",
        "*.bin binary diff",
        "*.bin diff binary",
        "* -binary",
        "* !binary",
        "* binary=x",
        "[attr]mine x -y z=1\n* mine",
        "* mine\n[attr]mine x",
        "[attr]one two a\n[attr]two one b\n* one",
        "[attr]binary x\n* binary",
        "[attr]m a\n[attr]m b\n* m",
        "[attr] m a\n* m",
        "[attr]m\n* m",
        "[attr]-m a\n* a",
        "[attr]m a -a\n* m",
        "* a -a",
        "* -a a",
        "* a=1 a=2",
        "# comment\n   * x\n\t*\ty  z\t\r\n\n",
        "!a x",
        "\\!a x",
        "\\#a x",
        "\"\\\"q\" x",
        "\"tab\\ta\" x",
        "\"b/c/x y\" x",
        "\"b/c/x\\040y\" x y",
        "\"bad\\q\" x",
        "\"open x",
        "\"a\"x y",
        "x\\ y x",
        "* builtin_x\na x",
        "* +x\na y",
        "* -",
        "* x,y",
        "* --x",
        "\u{feff}* x",
        "* x\0y\na z",
        "",
        "* x=",
        "* -x=1",
        "a.txt x\nA.TXT y",
        "[attr]",
        "\"[attr]m\" x\n* m",
        &long(2046),
        &long(2047),
        &long(2048),
        &long(2049),
    ]
    .into_iter()
    .enumerate()
    {
        git.write(".gitattributes", lines.as_bytes());
        compare_attributes(&git, lines).await;
        if i % 8 == 0 {
            git.write(".gitconfig", b"[core]\nignoreCase = true\n");
            compare_attributes(&git, lines).await;
            git.write(".gitconfig", b"");
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn every_attributes_file_counts() {
    let git = Repo::new("convert-files", HashAlgo::Sha1);
    git.write(".config/git/attributes", b"* user\n[attr]m from-user\n");
    compare_attributes(&git, "user").await;
    git.write(".gitattributes", b"* top m\n*.txt a=top b=top c=top\n");
    git.write(
        "b/.gitattributes",
        b"*.txt a=b b=b\n/a x\n[attr]m not-allowed\n* m\n",
    );
    git.write("b/c/.gitattributes", b"*.txt a=c !c\nd/e x\n");
    compare_attributes(&git, "directories").await;
    git.write(
        ".git/info/attributes",
        b"b/c/a.txt a=info\n[attr]m from-info\n",
    );
    compare_attributes(&git, "info").await;
    git.write("other", b"* other\n");
    git.write(".gitconfig", b"[core]\nattributesFile = other\n");
    compare_attributes(&git, "attributesFile").await;

    git.git(&["add", ".gitattributes", "b"]);
    git.write(".gitattributes", b"* changed\n");
    std::fs::remove_file(git.path("b/.gitattributes")).unwrap();
    compare_attributes(&git, "index").await;
    std::fs::remove_dir_all(git.path("b")).unwrap();
    compare_attributes(&git, "index only").await;
    #[cfg(unix)]
    {
        std::fs::remove_file(git.path(".gitattributes")).unwrap();
        std::os::unix::fs::symlink("other", git.path(".gitattributes")).unwrap();
        compare_attributes(&git, "link").await;
    }
}

const ATTRIBUTES: [&str; 14] = [
    "",
    "text",
    "-text",
    "text=auto",
    "text=other",
    "text=input",
    "eol=lf",
    "eol=crlf",
    "text=auto eol=lf",
    "text=auto eol=crlf",
    "-text eol=crlf",
    "crlf",
    "-crlf eol=lf",
    "binary",
];

const SETTINGS: [&str; 9] = [
    "",
    "autocrlf = true",
    "autocrlf = input",
    "eol = crlf",
    "eol = lf",
    "eol = native",
    "autocrlf = true\neol = lf",
    "autocrlf = input\neol = crlf",
    "autocrlf = false\neol = CRLF",
];

/// Files with different line endings, some of which look binary.
fn contents() -> Vec<Vec<u8>> {
    let long = "x".repeat(127);
    let mut all: Vec<_> = [
        "",
        "none",
        "lf\n",
        "crlf\r\n",
        "lf\nand\r\n",
        "cr\r",
        "cr\rcrlf\r\n",
        "\r\r\n",
        "nul\0\r\n",
        "\r\n",
        "\n",
        "tab\t\r\n",
        "\x01\r\n",
        "crlf\r\n\x1a",
        "\x1a\r\n",
        "del\x7f\r\n",
        "end\r\n\r",
    ]
    .map(|text| text.as_bytes().to_vec())
    .into();
    // Around the share of control characters that makes a file binary.
    all.push(format!("{long}\x01\r\n").into());
    all.push(format!("{long}x\x01\r\n").into());
    all.push(format!("{long}x\x01\x01\r\n").into());
    all
}

/// Write [`contents`] to a directory for each of [`ATTRIBUTES`].
fn write_files(git: &Repo, shift: usize) -> Vec<String> {
    let contents = contents();
    let mut names = Vec::new();
    for (dir, line) in ATTRIBUTES.iter().enumerate() {
        git.write(
            &format!("{dir}/.gitattributes"),
            format!("[0-9]* {line}\n").as_bytes(),
        );
        for file in 0..contents.len() {
            let name = format!("{dir}/{file}");
            git.write(&name, &contents[(file + shift) % contents.len()]);
            names.push(name);
        }
    }
    names
}

/// Add all files in memory, then with git, and compare the blobs and the
/// warnings.
#[maybe_async::maybe_async]
async fn compare_add(git: &Repo, names: &[String], renormalize: bool, what: &str) {
    let (repo, mut index) = open(git).await;
    let options = AddFileOptions {
        renormalize,
        ..AddFileOptions::default()
    };
    let mut warnings = BTreeSet::new();
    for name in names {
        let added = index.add_file(&repo, name.as_bytes(), &options).await;
        let added = added.unwrap_or_else(|error| panic!("{what:?}: {error}"));
        let change = added.eol_change.map(|change| change.names());
        warnings.extend(change.map(|(old, new)| {
            format!(
                "warning: in the working copy of '{name}', {old} will be replaced by {new} the \
                 next time Git touches it"
            )
        }));
    }
    let entries = index.entries().iter();
    let ours: Vec<_> = entries
        .filter(|entry| !entry.name.ends_with(b".gitattributes"))
        .map(|entry| format!("{} {}", entry.oid, text(&entry.name)))
        .collect();

    let args: &[&str] = if renormalize { &["--renormalize"] } else { &[] };
    let output = git.try_git(
        &[&["add"], args, &["--", "[0-9]*", ":!*.gitattributes"]].concat(),
        b"",
    );
    assert!(output.status.success(), "{output:?}");
    let theirs = git.git(&[
        "ls-files",
        "--format=%(objectname) %(path)",
        "--",
        ":!*.gitattributes",
    ]);
    let theirs: Vec<_> = theirs.lines().map(str::to_owned).collect();
    let mut theirs_sorted = theirs.clone();
    theirs_sorted.sort_by(|a, b| a[41..].cmp(&b[41..]));
    assert_eq!(ours, theirs_sorted, "{what:?}");
    let their_warnings = text(&output.stderr);
    let their_warnings = their_warnings.lines().map(str::to_owned).collect();
    assert_eq!(warnings, their_warnings, "{what:?}");
    for name in names {
        repo_has(&repo, &index, name).await;
    }
}

/// The blob of an entry must be stored.
#[maybe_async::maybe_async]
async fn repo_has(repo: &Repository, index: &IndexState, name: &str) {
    let blob = index.read_blob(repo, name.as_bytes()).await.unwrap();
    assert!(blob.is_some(), "{name}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn line_endings_are_converted_as_by_git() {
    let git = Repo::new("convert-eol", HashAlgo::Sha1);
    for settings in SETTINGS {
        // First new files, then others over blobs that can have CRLF.
        git.write(".gitconfig", format!("[core]\n{settings}\n").as_bytes());
        let _ = std::fs::remove_file(git.index_path());
        let names = write_files(&git, 0);
        compare_add(&git, &names, false, settings).await;

        git.write(".gitconfig", b"");
        git.write(".git/info/attributes", b"* -text\n");
        let _ = std::fs::remove_file(git.index_path());
        git.git(&["add", "--", "[0-9]*"]);
        std::fs::remove_file(git.path(".git/info/attributes")).unwrap();
        git.write(".gitconfig", format!("[core]\n{settings}\n").as_bytes());
        let base = std::fs::read(git.index_path()).unwrap();
        for shift in [1, 5, 10] {
            std::fs::write(git.index_path(), &base).unwrap();
            let names = write_files(&git, shift);
            compare_add(&git, &names, false, settings).await;
        }
        std::fs::write(git.index_path(), &base).unwrap();
        let names = write_files(&git, 0);
        compare_add(&git, &names, true, settings).await;
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn unsafe_line_endings_can_be_refused() {
    let git = Repo::new("convert-safe", HashAlgo::Sha1);
    git.write("lf", b"one\n");
    git.write("crlf", b"one\r\n");
    git.write("mixed", b"one\r\ntwo\n");
    git.write("binary", b"\0\r\n");
    for safe in ["true", "warn", "false"] {
        for settings in SETTINGS {
            for line in ["", "* text", "* text=auto", "* eol=crlf"] {
                let config = format!("[core]\nsafecrlf = {safe}\n{settings}\n");
                git.write(".gitconfig", config.as_bytes());
                git.write(".gitattributes", line.as_bytes());
                for name in ["lf", "crlf", "mixed", "binary"] {
                    let (repo, mut index) = open(&git).await;
                    let options = AddFileOptions::default();
                    let added = index.add_file(&repo, name.as_bytes(), &options).await;
                    let theirs = git.try_git(&["hash-object", "-w", name], b"");
                    let errors = text(&theirs.stderr);
                    let what = format!("{config}{line} {name}: {errors}");
                    assert_eq!(added.is_ok(), theirs.status.success(), "{what}");
                    match added {
                        Ok(added) => {
                            assert_eq!(added.eol_change.is_some(), !errors.is_empty(), "{what}")
                        }
                        Err(error) => {
                            assert_eq!(errors, format!("fatal: {}\n", error_text(&error)), "{what}")
                        }
                    }
                }
            }
        }
    }
}

/// The message without what `add_file` puts before it.
fn error_text(error: &std::io::Error) -> String {
    let text = error.to_string();
    let start = text.find("': ").map_or(0, |at| at + 3);
    text[start..].into()
}
