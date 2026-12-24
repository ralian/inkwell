//! Filters against the installed `git add`. Each test runs blocking under
//! `sync` and on tokio under `async`.
#![cfg(unix)]

mod common;

use std::ffi::OsString;
use std::path::Path;

use common::repo::Repo;
use inkwell::hash::HashAlgo;
use inkwell::lockfile::LockRepository;
use inkwell::read_cache::{AddFileOptions, IndexState, ReadOptions, RefreshOptions};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> Repository {
    let home = git.path("").into_os_string();
    let var = |name: &str| match name {
        "HOME" => Some(home.clone()),
        "GIT_CONFIG_NOSYSTEM" | "GIT_ATTR_NOSYSTEM" => Some(OsString::from("1")),
        _ => None,
    };
    let env = SetupEnv::from_vars(var).unwrap();
    let found = Discovered::find(&git.path(""), &env).await.unwrap();
    found.open().await.unwrap()
}

/// Add files to a new index: their blobs, or why it failed, and why filters
/// failed.
#[maybe_async::maybe_async]
async fn add(git: &Repo, names: &[&str]) -> (Result<Vec<String>, String>, Vec<String>) {
    let repo = open(git).await;
    let mut index = IndexState::new(HashAlgo::Sha1);
    let mut problems = Vec::new();
    for name in names {
        let options = AddFileOptions::default();
        match index.add_file(&repo, name.as_bytes(), &options).await {
            Ok(added) => problems.extend(added.filter_error),
            Err(error) => return (Err(error.to_string()), problems),
        }
    }
    let oid = |name: &&str| {
        let pos = index.name_pos(name.as_bytes()).unwrap();
        index.entries()[pos].oid.to_string()
    };
    (Ok(names.iter().map(oid).collect()), problems)
}

/// The same with git.
fn git_add(git: &Repo, names: &[&str]) -> Result<Vec<String>, String> {
    let _ = std::fs::remove_file(git.index_path());
    let output = git.try_git(&[&["add", "--"], names].concat(), b"");
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let oid = |name: &&str| git.git(&["ls-files", "--format=%(objectname)", "--", name]);
    Ok(names.iter().map(oid).collect())
}

#[maybe_async::maybe_async]
async fn compare(git: &Repo, names: &[&str], what: &str) -> (Result<(), String>, Vec<String>) {
    let (ours, problems) = add(git, names).await;
    let theirs = git_add(git, names);
    match (ours, theirs) {
        (Ok(ours), Ok(theirs)) => {
            assert_eq!(ours, theirs, "{what}");
            (Ok(()), problems)
        }
        (Err(ours), Err(_)) => (Err(ours), problems),
        (ours, theirs) => panic!("{what}: {ours:?} {theirs:?}"),
    }
}

/// Instead of a number of failures: nothing is stored, even if the filter is
/// optional.
const NO_START: usize = usize::MAX;

/// Quote a value for a configuration file.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn commands_filter_as_in_git() {
    let git = Repo::new("filter-clean", HashAlgo::Sha1);
    let big = "0123456789abcde\n".repeat(1 << 16);
    let names = ["file", "crlf", "empty", "big", "it's a %f!/$x \"é\""];
    let data = ["Text\n", "One\r\nTwo\r\n", "", &big, "Name\n"];
    for (name, data) in names.iter().zip(data) {
        git.write(name, data.as_bytes());
    }
    // The settings, and how many files are stored without the filter.
    for (settings, failures) in [
        ("clean = tr a-z A-Z", 0),
        ("clean = cat", 0),
        ("clean = printf %%s %f", 0),
        (
            "clean = printf '%%s|' %f %f \"$PWD\" \"${GIT_DIR-unset}\"",
            0,
        ),
        ("clean = printf 'a\\\\r\\\\nb'", 0),
        ("clean = head -c 3", 0),
        ("clean = true", 0),
        (
            "clean = git rev-parse --absolute-git-dir --show-toplevel",
            0,
        ),
        ("clean = false", 5),
        ("clean = echo partly; exit 3", 5),
        ("clean = kill -9 $$", 5),
        ("clean = no-such-program 2>&-", 5),
        ("clean = ", 0),
        ("smudge = cat", 0),
        ("clean = tr a-z A-Z\nprocess = ", 0),
        ("process = false\nclean = tr a-z A-Z", NO_START),
        ("process = no-such-program 2>&-", NO_START),
        ("process = cat", 5),
    ] {
        for required in [false, true] {
            for eol in ["", " text"] {
                let lines = settings.lines().map(|line| {
                    let (key, value) = line.split_once(" = ").unwrap();
                    format!("{key} = {}\n", quoted(value))
                });
                let lines: String = lines.collect();
                let config = format!("[filter \"My.x\"]\n{lines}required = {required}\n");
                git.write(".gitconfig", config.as_bytes());
                git.write(
                    ".git/info/attributes",
                    format!("* filter=My.x{eol}\n").as_bytes(),
                );
                let (result, problems) = compare(&git, &names, &config).await;
                let does_nothing = ["clean = ", "smudge = cat", "clean = tr a-z A-Z\nprocess = "];
                if failures == NO_START {
                    let error = result.unwrap_err();
                    assert!(error.contains("cannot start external filter"), "{error}");
                } else if required && (failures > 0 || does_nothing.contains(&settings)) {
                    let error = result.unwrap_err();
                    assert!(
                        error.contains("file: clean filter 'My.x' failed"),
                        "{error}"
                    );
                } else {
                    result.unwrap();
                    assert_eq!(problems.len(), failures, "{config}: {problems:?}");
                }
            }
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn filters_that_are_not_configured_are_refused() {
    let git = Repo::new("filter-missing", HashAlgo::Sha1);
    git.write("file", b"text");
    git.write("other", b"text");
    git.write(".git/info/attributes", b"file filter=lfs\n");
    for config in [
        "",
        "[filter \"LFS\"]\nclean = cat\n",
        "[filter \"lfs\"]\nrequired = false\n",
        "[filter \"lfs\"]\nother = x\n",
    ] {
        git.write(".gitconfig", config.as_bytes());
        let error = add(&git, &["file"]).await.0.unwrap_err();
        assert!(error.contains("'lfs', which is not configured"), "{error}");
        let (other, _) = add(&git, &["other"]).await;
        assert!(other.is_ok());
    }
    for line in ["filter", "-filter", "!filter"] {
        git.write(".git/info/attributes", format!("file {line}\n").as_bytes());
        compare(&git, &["file"], line).await.0.unwrap();
    }
    git.write(".gitconfig", b"[filter \"lfs\"]\nclean\n");
    let home = git.path("").into_os_string();
    let env = SetupEnv::from_vars(|name| (name == "HOME").then(|| home.clone())).unwrap();
    let found = Discovered::find(&git.path(""), &env).await;
    assert!(found.is_err());
}

/// Set up `filter.py` with some capabilities.
fn set_process(git: &Repo, capabilities: &str, required: bool) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/filter.py");
    let command = format!("python3 '{}' .git/log {capabilities}", script.display());
    let command = quoted(&command);
    let config = format!("[filter \"x\"]\nprocess = {command}\nrequired = {required}\n");
    git.write(".gitconfig", config.as_bytes());
    git.write(".git/info/attributes", b"* filter=x\n");
}

fn take_log(git: &Repo) -> String {
    let log = std::fs::read_to_string(git.path(".git/log")).unwrap_or_default();
    let _ = std::fs::remove_file(git.path(".git/log"));
    log
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn processes_filter_as_in_git() {
    let git = Repo::new("filter-process", HashAlgo::Sha1);
    let names = [
        "a",
        "abort",
        "b",
        "big",
        "die",
        "die-late",
        "e",
        "empty",
        "error",
        "late-error",
        "n o",
        "strange",
        "z",
    ];
    for name in names {
        git.write(name, format!("Text of {name}\r\n").as_bytes());
    }
    git.write("big", "aB\n".repeat(100_000).as_bytes());
    git.write("empty", b"");
    let without = |left_out: &[&str]| -> Vec<_> {
        let names = names.into_iter();
        names.filter(|name| !left_out.contains(name)).collect()
    };
    for (capabilities, names, failures) in [
        ("clean", without(&["abort"]), 5),
        (
            "clean smudge delay",
            without(&["abort", "die", "die-late", "strange"]),
            2,
        ),
        ("clean", names.to_vec(), 12),
        ("smudge", names.to_vec(), 0),
        ("", names.to_vec(), 0),
    ] {
        set_process(&git, capabilities, false);
        let (result, problems) = compare(&git, &names, capabilities).await;
        result.unwrap();
        assert_eq!(problems.len(), failures, "{capabilities}: {problems:?}");
        // Both wait until the program has stopped. One that is killed can
        // still write to the log, at any time.
        let log = |git: &Repo| {
            let log = take_log(git);
            assert!(log.ends_with("stop\n"), "{log}");
            log.replace("stop\n", "")
        };
        log(&git);
        let _ = add(&git, &names).await;
        let ours = log(&git);
        git_add(&git, &names).unwrap();
        assert_eq!(ours, log(&git), "{capabilities}");
    }
    for (name, capabilities) in names
        .iter()
        .flat_map(|name| [(name, "clean"), (name, "smudge")])
    {
        set_process(&git, capabilities, true);
        let (result, _) = compare(&git, &[name], name).await;
        let is_good = ["a", "b", "big", "e", "empty", "n o", "z"].contains(name);
        assert_eq!(
            result.is_ok(),
            is_good && capabilities == "clean",
            "{name}: {result:?}"
        );
    }
    take_log(&git);
    // Git gives up here, even if the filter is optional.
    set_process(&git, "clean other", false);
    let (_, problems) = add(&git, &["a"]).await;
    assert_eq!(problems.len(), 1);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn refresh_compares_filtered_contents() {
    let git = Repo::new("filter-refresh", HashAlgo::Sha1);
    set_process(&git, "clean", true);
    git.write("same", b"Text");
    git.write("other", b"Text");
    git.git(&["add", "same", "other"]);
    take_log(&git);
    git.age("same");
    git.write("other", b"tEXT");
    git.age("other");
    let repo = open(&git).await;
    let options = ReadOptions::default();
    let index = IndexState::read(HashAlgo::Sha1, repo.index_file(), &options).await;
    let mut index = index.unwrap();
    let options = RefreshOptions::default();
    let issues = index.refresh(&repo, &options, |_| true).await;
    assert_eq!(issues.len(), 1);
    // One program did everything, and stops with the repository.
    let log = std::fs::read_to_string(git.path(".git/log")).unwrap();
    assert_eq!(
        (log.matches("start").count(), log.contains("stop")),
        (1, false),
        "{log}"
    );
    drop(repo);
    assert!(take_log(&git).ends_with("stop\n"));
}
