//! `inkwell::setup` against the installed `git rev-parse`. Each test runs
//! blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test setup
//! cargo test -p inkwell-vcs --test setup --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use common::repo::Repo;
use inkwell::hash::HashAlgo;
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::read_cache::*;
use inkwell::setup::{Discovered, SetupEnv, SetupError};

/// The variables that `Repo::try_git` sets.
fn env(git: &Repo) -> Result<SetupEnv, SetupError> {
    SetupEnv::from_vars(|name| {
        let own = git.env.iter().rev().find(|(key, _)| *key == name);
        match name {
            _ if own.is_some() => own.map(|(_, value)| value.into()),
            "HOME" => Some(git.path("").into()),
            "GIT_CONFIG_NOSYSTEM" => Some("1".into()),
            _ => None,
        }
    })
}

#[maybe_async::maybe_async]
async fn find(git: &Repo, start: &str) -> Result<Discovered, SetupError> {
    Discovered::find(&git.path(start), &env(git)?).await
}

/// Both must find the same repository, or both must fail.
#[maybe_async::maybe_async]
async fn compare(git: &Repo, start: &str) -> Result<Discovered, SetupError> {
    let found = find(git, start).await;
    let rev_parse = |options: &[&str]| {
        let args = [&["-C", start, "rev-parse"], options].concat();
        let output = git.try_git(&args, b"");
        let text = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        let text = text.trim_end_matches('\n').to_owned();
        output.status.success().then_some(text).ok_or(stderr)
    };
    let context = format!("{start:?} {:?} {found:?}", git.env);
    if let Err(SetupError::Io { .. }) = found {
        // Git only notices a missing work tree when it needs it.
        let status = git.try_git(&["-C", start, "status"], b"").status;
        assert!(!status.success(), "{context}");
        return found;
    }
    let git_dir = rev_parse(&["--absolute-git-dir"]);
    let expected = git_dir
        .as_ref()
        .map(|dir| PathBuf::from(dir).canonicalize().unwrap());
    let git_dir = found.as_ref().map(|found| found.git_dir.clone());
    assert_eq!(git_dir.ok(), expected.ok(), "{context}");
    let found = found?;

    let common = rev_parse(&["--path-format=absolute", "--git-common-dir"]).unwrap();
    let common = PathBuf::from(common).canonicalize().unwrap();
    assert_eq!(found.common_dir, common, "{context}");
    let top = rev_parse(&["--show-toplevel"]).ok().map(PathBuf::from);
    assert_eq!(found.worktree, top, "{context}");
    let inside = rev_parse(&["--is-inside-work-tree"]).unwrap() == "true";
    assert_eq!(found.prefix.is_some(), inside, "{context}");
    let prefix = rev_parse(&["--show-prefix"]).unwrap();
    let found_prefix = found.prefix.clone().unwrap_or_default();
    assert_eq!(found_prefix, prefix.as_bytes(), "{context}");
    let algo = rev_parse(&["--show-object-format"]).unwrap();
    assert_eq!(found.format.hash_algo.name(), algo, "{context}");
    let branch = git.try_git(&["-C", start, "symbolic-ref", "-q", "--short", "HEAD"], b"");
    let branch = branch.stdout.trim_ascii_end().to_vec();
    assert_eq!(
        found.branch.clone().unwrap_or_default(),
        branch,
        "{context}"
    );
    Ok(found)
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn repositories_are_found() {
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        let git = Repo::new("setup-find", algo);
        git.write("a/b/file", b"");
        git.write("plain/.git/x", b"");
        git.git(&["init", "-q", "--bare", "bare.git"]);
        git.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git.git(&["worktree", "add", "-q", "-b", "topic/x", "linked"]);
        git.git(&["init", "-q", "--separate-git-dir", "separate", "with-file"]);
        git.write("with-file/dir/file", b"");
        symlink(git.path("a"), git.path("link")).unwrap();

        for start in ["", "a", "a/b", "link/b", ".git", ".git/refs", "plain"] {
            compare(&git, start).await.unwrap();
        }
        let bare = compare(&git, "bare.git/objects").await.unwrap();
        let opened = bare.open().await;
        assert!(bare.worktree.is_none() && opened.is_err());
        let linked = compare(&git, "linked").await.unwrap();
        assert_eq!(linked.branch.as_deref(), Some(&b"topic/x"[..]));
        assert_ne!(linked.git_dir, linked.common_dir);
        let found = compare(&git, "with-file/dir").await.unwrap();
        assert_eq!(found.git_dir, git.path("separate").canonicalize().unwrap());

        git.git(&["checkout", "-q", "--detach"]);
        let detached = compare(&git, "").await.unwrap();
        assert_eq!(detached.branch, None);
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn variables_and_settings_move_the_work_tree() {
    let mut git = Repo::new("setup-env", HashAlgo::Sha1);
    git.write("a/b/file", b"");
    git.git(&["init", "-q", "--bare", "bare.git"]);
    let root = git.path("").canonicalize().unwrap().display().to_string();
    let absolute = format!("{root}/a");
    let sets: [&[(&str, &str)]; 12] = [
        &[("GIT_DIR", ".git")],
        &[("GIT_DIR", "../../.git")],
        &[("GIT_DIR", "../bare.git")],
        &[("GIT_DIR", "nowhere")],
        &[("GIT_WORK_TREE", "..")],
        &[("GIT_WORK_TREE", &absolute)],
        &[("GIT_DIR", "../.git"), ("GIT_WORK_TREE", "b")],
        &[("GIT_DIR", "../.git"), ("GIT_IMPLICIT_WORK_TREE", "0")],
        &[("GIT_CEILING_DIRECTORIES", &root)],
        &[("GIT_CEILING_DIRECTORIES", &absolute)],
        &[("GIT_CEILING_DIRECTORIES", "a:/nowhere")],
        &[("GIT_CEILING_DIRECTORIES", "")],
    ];
    let configs: [&[&str]; 5] = [
        &["core.bare", "false"],
        &["core.worktree", "../a"],
        &["core.worktree", &absolute],
        &["--unset", "core.worktree"],
        &["core.bare", "true"],
    ];
    let (mut found, mut failed) = (0, 0);
    for config in configs {
        git.env.clear();
        git.git(&[&["config", "--file", ".git/config"], config].concat());
        for set in sets.iter().chain([&&[][..]]) {
            git.env = set.iter().map(|&(k, v)| (k, v.to_owned())).collect();
            // Git gets these relative to `a`, too, if it is started there.
            for start in ["", "a", "a/b", "bare.git"] {
                match compare(&git, start).await {
                    Ok(_) => found += 1,
                    Err(_) => failed += 1,
                }
            }
        }
    }
    assert!(found > 100 && failed > 20, "{found} {failed}");

    git.env = vec![("GIT_OBJECT_DIRECTORY", "x".into())];
    let error = find(&git, "").await.unwrap_err();
    assert!(matches!(error, SetupError::Environment { .. }));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn bad_formats_are_refused() {
    let git = Repo::new("setup-format", HashAlgo::Sha1);
    git.write("sub/file", b"");
    for (config, valid) in [
        ("", true),
        (
            "[core]\nbare = true\n[extensions]\nobjectFormat = sha256\n",
            true,
        ),
        ("[core]\nrepositoryFormatVersion = 2\n", false),
        ("[core]\nrepositoryFormatVersion = x\n", false),
        (
            "[core]\nrepositoryFormatVersion = 0\n[extensions]\nx = 1\n",
            true,
        ),
        (
            "[core]\nrepositoryFormatVersion = 1\n[extensions]\nx = 1\n",
            false,
        ),
        (
            "[core]\nrepositoryFormatVersion = 0\n[extensions]\nobjectFormat = sha1\n",
            false,
        ),
        (
            "[core]\nrepositoryFormatVersion = 1\n[extensions]\nobjectFormat = md5\n",
            false,
        ),
        (
            "[core]\nrepositoryFormatVersion = 1\n[extensions]\nobjectFormat = sha256\n",
            true,
        ),
        (
            "[core]\nrepositoryFormatVersion = 0\n[extensions]\npreciousObjects\n",
            true,
        ),
        ("[core\n", false),
    ] {
        git.write(".git/config", config.as_bytes());
        let found = compare(&git, "sub").await;
        assert_eq!(found.is_ok(), valid, "{config}");
    }
    git.write(
        ".git/config",
        b"[core]\nrepositoryFormatVersion = 1\n[extensions]\nrefStorage = reftable\n",
    );
    let found = find(&git, "").await.unwrap();
    let opened = found.open().await;
    assert!(opened.is_err());

    git.write(".git/config", b"");
    for text in ["", "gitdir: ", "gitdir: nowhere\n", "x"] {
        git.write("sub/.git", text.as_bytes());
        let error = compare(&git, "sub").await.unwrap_err();
        assert!(matches!(error, SetupError::GitFile { .. }), "{text}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn repositories_of_others_must_be_listed() {
    let mut git = Repo::new("setup-owner", HashAlgo::Sha1);
    git.write("sub/file", b"");
    git.git(&["init", "-q", "--bare", "bare.git"]);
    let root = git.path("").canonicalize().unwrap();
    let parent = root.parent().unwrap().display().to_string();
    let root = root.display().to_string();
    let entries = [
        (vec![], false),
        (vec!["*".to_owned()], true),
        (vec![root.clone()], true),
        (vec![root.clone(), String::new()], false),
        (vec![format!("{root}/sub")], false),
        (vec![format!("{parent}/*")], true),
        (vec![format!("{root}/*")], false),
        (vec!["~/".into()], true),
        (vec!["sub/..".into()], false),
    ];
    for (dirs, safe) in entries {
        git.env = vec![("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1".into())];
        let lines = dirs.iter().map(|dir| format!("directory = {dir}\n"));
        let config = format!("[safe]\n{}", lines.collect::<String>());
        git.write(".gitconfig", config.as_bytes());
        let found = compare(&git, "sub").await;
        assert_eq!(found.is_ok(), safe, "{dirs:?}");
        if let Err(error) = found {
            assert!(matches!(error, SetupError::DubiousOwnership(_)));
        }
    }
    // The repository cannot vouch for itself.
    git.write(".gitconfig", b"");
    git.write(".git/config", b"[safe]\ndirectory = *\n");
    compare(&git, "").await.unwrap_err();

    git.env.clear();
    git.write(".gitconfig", b"[safe]\nbareRepository = explicit\n");
    let error = compare(&git, "bare.git").await.unwrap_err();
    assert!(matches!(error, SetupError::BareRepository(_)));
    compare(&git, ".git").await.unwrap();
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn a_found_repository_can_be_used() {
    let mut git = Repo::new("setup-open", HashAlgo::Sha256);
    git.write("dir/file", b"text\n");
    git.git(&["config", "core.fileMode", "false"]);
    git.env = vec![("GIT_INDEX_FILE", "other-index".into())];
    let found = find(&git, "dir").await.unwrap();
    let repo = found.open().await.unwrap();
    assert_eq!(repo.hash_algo(), HashAlgo::Sha256);
    assert!(!repo.index_config().trust_executable_bit);

    let lock = hold_locked_index(&repo).await.unwrap();
    let options = ReadOptions::default();
    let index = IndexState::read(repo.hash_algo(), repo.index_file(), &options);
    let mut index = index.await.unwrap();
    let path = [found.prefix.as_deref().unwrap(), b"file"].concat();
    let options = AddFileOptions::default();
    index.add_file(&repo, &path, &options).await.unwrap();
    let options = WriteOptions::default();
    index.write_locked(&repo, lock, &options).await.unwrap();
    assert!(git.path("other-index").exists());
    assert_eq!(git.git(&["ls-files"]), "dir/file");
}

/// Add a file to a new index, as `git add` does. `None` if it is refused.
#[maybe_async::maybe_async]
async fn add(git: &Repo, name: &str) -> Option<String> {
    let repo = find(git, "").await.unwrap().open().await.unwrap();
    let options = ReadOptions::default();
    let index = IndexState::read(repo.hash_algo(), repo.index_file(), &options).await;
    let mut index = index.unwrap();
    let options = AddFileOptions::default();
    match index.add_file(&repo, name.as_bytes(), &options).await {
        Ok(_) => {
            let pos = index.name_pos(name.as_bytes()).unwrap();
            Some(index.entries()[pos].oid.to_string())
        }
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
            None
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn stored_contents_never_differ_from_git() {
    const CONTENTS: [&str; 10] = [
        "",
        "one\n",
        "one\r\n",
        "one\r\ntwo\n",
        "\r\n\0",
        "\r\n\r",
        "\r\r\n",
        "a\rb",
        "\r\n\x01\x02",
        "no line break",
    ];
    let git = Repo::new("setup-convert", HashAlgo::Sha1);
    for (i, contents) in CONTENTS.iter().enumerate() {
        git.write(&i.to_string(), contents.as_bytes());
    }
    let names: Vec<_> = (0..CONTENTS.len()).map(|i| i.to_string()).collect();
    for (auto, safe, expected) in [
        ("false", "true", 10),
        ("true", "false", 7),
        ("INPUT", "warn", 7),
        ("true", "true", 6),
    ] {
        let config = format!("[core]\nautocrlf = {auto}\nsafecrlf = {safe}\n");
        git.write(".gitconfig", config.as_bytes());
        let mut stored = 0;
        for name in &names {
            let Some(oid) = add(&git, name).await else {
                continue;
            };
            assert_eq!(git.git(&["hash-object", name]), oid, "{config}{name}");
            stored += 1;
        }
        assert_eq!(stored, expected, "{config}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn all_attributes_are_noticed() {
    let mut git = Repo::new("setup-attributes", HashAlgo::Sha1);
    git.write("dir/file", b"one\r\n");
    git.write("attributes", b"* text\n");
    let as_is = git.git(&["hash-object", "--no-filters", "dir/file"]);
    let stored = add(&git, "dir/file").await;
    assert_eq!(stored.as_ref(), Some(&as_is));

    // Each of these makes git convert the file.
    for config in [
        "attributesFile = ~/attributes",
        "attributesFile = attributes",
    ] {
        git.write(".gitconfig", format!("[core]\n{config}\n").as_bytes());
        assert_ne!(git.git(&["hash-object", "dir/file"]), as_is);
        let stored = add(&git, "dir/file").await;
        assert_eq!(stored, None, "{config}");
    }
    git.write(".gitconfig", b"");
    git.write(".config/git/attributes", b"* text\n");
    assert_ne!(git.git(&["hash-object", "dir/file"]), as_is);
    let stored = add(&git, "dir/file").await;
    assert_eq!(stored, None);

    // An empty file or another one in its place has no effect.
    git.write(".gitconfig", b"[core]\nattributesFile = /dev/null\n");
    assert_eq!(git.git(&["hash-object", "dir/file"]), as_is);
    let stored = add(&git, "dir/file").await;
    assert_eq!(stored.as_ref(), Some(&as_is));

    git.write(".gitconfig", b"[attr]\ntree = HEAD\n");
    std::fs::remove_file(git.path(".config/git/attributes")).unwrap();
    let stored = add(&git, "dir/file").await;
    assert_eq!(stored, None);
    git.write(".gitconfig", b"");

    // Only in the index.
    for name in [".gitattributes", "dir/.gitattributes"] {
        git.write(name, b"* text\n");
        git.git(&["add", name]);
        std::fs::remove_file(git.path(name)).unwrap();
        let stored = add(&git, "dir/file").await;
        assert_eq!(stored, None, "{name}");
        git.git(&["add", "dir/file"]);
        assert!(!git.git(&["ls-files", "-s", "dir/file"]).contains(&as_is));
        git.git(&["rm", "-q", "--cached", name, "dir/file"]);
    }
    let stored = add(&git, "dir/file").await;
    assert_eq!(stored, Some(as_is));

    git.env = vec![("GIT_ATTR_SOURCE", "HEAD".into())];
    let error = find(&git, "").await.unwrap_err();
    assert!(matches!(error, SetupError::Environment { .. }));
}
