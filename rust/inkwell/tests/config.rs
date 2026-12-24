//! `inkwell::config` against the installed `git config`. Each test runs
//! blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test config
//! cargo test -p inkwell-vcs --test config --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::ffi::OsString;
use std::path::Path;

use common::Rng;
use common::repo::Repo;
use inkwell::config::{Config, ConfigEntry, ConfigEnv, ConfigRepo, ReadConfigError};
use inkwell::hash::HashAlgo;

/// What `git config --list -z` prints.
fn parse_list(output: &[u8]) -> Vec<ConfigEntry> {
    let entries = output.split(|&byte| byte == 0);
    let entries = entries.filter(|entry| !entry.is_empty());
    let split = |entry: &[u8]| {
        let mut parts = entry.splitn(2, |&byte| byte == b'\n');
        let key = parts.next().unwrap().to_vec();
        (key, parts.next().map(<[u8]>::to_vec))
    };
    entries.map(split).collect()
}

/// The variables that `Repo::try_git` sets.
fn env(git: &Repo) -> Result<ConfigEnv, ReadConfigError> {
    ConfigEnv::from_vars(|name| {
        let own = git.env.iter().rev().find(|(key, _)| *key == name);
        match name {
            _ if own.is_some() => own.map(|(_, value)| value.into()),
            "HOME" => Some(git.path("").into()),
            "GIT_CONFIG_NOSYSTEM" => Some(OsString::from("1")),
            _ => None,
        }
    })
}

#[maybe_async::maybe_async]
async fn read(git: &Repo) -> Result<Config, ReadConfigError> {
    let (git_dir, worktree) = (git.path(".git"), git.path(""));
    let repo = ConfigRepo {
        git_dir: &git_dir,
        common_dir: &git_dir,
        worktree: Some(&worktree),
        branch: Some(b"main"),
        worktree_config: true,
    };
    Config::read(&env(git)?, Some(&repo)).await
}

/// Both must read the same settings, or both must fail.
#[maybe_async::maybe_async]
async fn compare(git: &Repo) -> Option<Config> {
    let output = git.try_git(&["config", "--list", "-z"], b"");
    let config = read(git).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        config.is_ok(),
        output.status.success(),
        "{config:?}\n{stderr}"
    );
    let config = config.ok()?;
    assert_eq!(config.entries(), parse_list(&output.stdout));
    Some(config)
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn files_are_parsed_like_git() {
    const PIECES: [&str; 40] = [
        "[core]",
        "[a.b]",
        "[A \"b c\"]",
        "[a \"\\\"x\\\\\"]",
        "[a",
        "[]",
        "[ \"x\"]",
        "[a \"b\" ]",
        "\n",
        "\n",
        "\n",
        "\r\n",
        "\r",
        " ",
        "\t",
        "=",
        "=",
        " = ",
        "key",
        "Key-2",
        "k_y",
        "9",
        "value",
        "two words",
        "\"quoted  \"",
        "\"",
        "\\",
        "\\\n",
        "\\n",
        "\\t",
        "\\b",
        "\\\"",
        "\\x",
        "#",
        ";",
        "# note",
        "\n[s]\nx = ",
        "\nname = ",
        "\u{e9}",
        "\x0c",
    ];
    let git = Repo::new("config-syntax", HashAlgo::Sha1);
    let mut rng = Rng::new(7);
    let path = git.path("file");
    let (mut valid, mut invalid) = (0, 0);
    for round in 0..1500 {
        let mut text = String::new();
        if rng.below(20) == 0 {
            text.push('\u{feff}');
        }
        if round % 2 == 0 {
            text.push_str("[s]\nx = ");
        }
        for _ in 0..rng.below(9) {
            text.push_str(PIECES[rng.below(PIECES.len())]);
        }
        git.write("file", text.as_bytes());
        let output = git.try_git(&["config", "--file", "file", "--list", "-z"], b"");
        match Config::read_file(&path).await {
            Ok(config) => {
                assert!(output.status.success(), "{text:?}");
                let config = config.unwrap();
                assert_eq!(config.entries(), parse_list(&output.stdout), "{text:?}");
                valid += 1;
            }
            Err(ReadConfigError::Syntax { line, .. }) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let expected = format!("bad config line {line} in file");
                assert!(stderr.contains(&expected), "{text:?}: {line}, {stderr}");
                invalid += 1;
            }
            Err(error) => panic!("{error}"),
        }
    }
    assert!(valid > 200 && invalid > 200, "{valid} {invalid}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn files_are_read_in_order() {
    let mut git = Repo::new("config-order", HashAlgo::Sha1);
    git.git(&["config", "extensions.worktreeConfig", "true"]);
    git.write(".config/git/config", b"[a]\nx = xdg\n");
    git.write(".gitconfig", b"[a]\nx = user\nflag\n");
    git.write(".git/config.worktree", b"[a]\nx = worktree\n");
    let config = compare(&git).await.unwrap();
    assert_eq!(config.value("a.x"), Some(Some(&b"worktree"[..])));
    assert_eq!(config.bool("a.flag"), Ok(Some(true)));
    assert_eq!(config.value("a.flag"), Some(None));
    assert_eq!(config.value("a.y"), None);
    assert!(config.string("a.flag").is_err() && config.int("a.x").is_err());

    git.env = vec![
        ("GIT_CONFIG_COUNT", "1".into()),
        ("GIT_CONFIG_KEY_0", "A.X".into()),
        ("GIT_CONFIG_VALUE_0", "count".into()),
        ("GIT_CONFIG_PARAMETERS", "'a.x'='it'\\''s' 'a.flag'".into()),
    ];
    let config = compare(&git).await.unwrap();
    assert_eq!(config.string("a.x"), Ok(Some(&b"it's"[..])));

    // Without a repository, only what it cannot change is left.
    let protected = Config::read(&env(&git).unwrap(), None).await.unwrap();
    let values: Vec<_> = protected.all("a.x").flatten().collect();
    assert_eq!(values, [&b"xdg"[..], b"user", b"count", b"it's"]);

    git.env = vec![("GIT_CONFIG_GLOBAL", "/dev/null".into())];
    compare(&git).await.unwrap();
    git.env = vec![
        ("GIT_CONFIG_NOSYSTEM", "0".into()),
        (
            "GIT_CONFIG_SYSTEM",
            git.path("system").display().to_string(),
        ),
    ];
    git.write("system", b"[a]\nx = system\n");
    let config = compare(&git).await.unwrap();
    assert_eq!(config.all("a.x").count(), 4);
    for (key, value) in [
        ("GIT_CONFIG_COUNT", "x"),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_PARAMETERS", "'a.b"),
        ("GIT_CONFIG_NOSYSTEM", "maybe"),
    ] {
        git.env = vec![(key, value.into())];
        let config = compare(&git).await;
        assert_eq!(config, None, "{key}={value}");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn files_are_included() {
    let mut git = Repo::new("config-include", HashAlgo::Sha1);
    git.write(
        "inc/one",
        b"[a]\nx = one\n[include]\npath = two\n[a]\ny = one\n",
    );
    git.write("inc/two", b"[a]\nx = two\n");
    let root = git.path("").canonicalize().unwrap();
    let root = root.display();
    let conditions = [
        "gitdir:~/".to_owned(),
        "gitdir:./.git".into(),
        "gitdir:./.GIT".into(),
        "gitdir/i:./.GIT".into(),
        "gitdir:.git".into(),
        "gitdir:other/".into(),
        format!("gitdir:{root}/"),
        format!("gitdir:{root}/.git"),
        "onbranch:main".into(),
        "onbranch:m*".into(),
        "onbranch:main/".into(),
        "unknown:x".into(),
        "nothing".into(),
        "hasconfig:remote.*.url:https://example.com/**".into(),
        "hasconfig:remote.*.url:https://example.org/**".into(),
    ];
    for path in ["~/inc/one", "inc/one", "missing"] {
        let user = format!("[a]\nx = 0\n[include]\npath = {path}\n[a]\nx = 9\n");
        git.write(".gitconfig", user.as_bytes());
        compare(&git).await.unwrap();
    }
    git.git(&["config", "remote.o.url", "https://example.com/a/b"]);
    let mut included = 0;
    for condition in &conditions {
        let user = format!("[includeIf \"{condition}\"]\npath = inc/one\n");
        git.write(".gitconfig", user.as_bytes());
        let config = compare(&git).await.unwrap();
        included += usize::from(config.value("a.x").is_some());
    }
    // Newer than the git that may be installed.
    for (condition, expected) in [
        (format!("worktree:{root}"), true),
        ("worktree/i:~".into(), true),
        ("worktree:nowhere".into(), false),
        ("hostname:*".into(), true),
        ("hostname:no such host".into(), false),
    ] {
        let user = format!("[includeIf \"{condition}\"]\npath = inc/one\n");
        git.write(".gitconfig", user.as_bytes());
        let config = read(&git).await.unwrap();
        assert_eq!(config.value("a.x").is_some(), expected, "{condition}");
    }
    assert_eq!(included, 9);

    // What cannot be included.
    git.write("inc/url", b"[remote \"p\"]\nurl = x\n");
    for user in [
        "[include]\npath\n",
        "[include]\npath = ~nobody-has-this-name/x\n",
        "[include]\npath = .gitconfig\n",
        "[include]\npath = inc/bad\n",
        "[includeIf \"hasconfig:remote.*.url:x\"]\npath = inc/url\n",
    ] {
        git.write("inc/bad", b"[a\n");
        git.write(".gitconfig", user.as_bytes());
        let config = compare(&git).await;
        assert_eq!(config, None, "{user}");
    }
    git.write(".gitconfig", b"");
    git.env = vec![("GIT_CONFIG_PARAMETERS", "'include.path'='inc/one'".into())];
    let config = compare(&git).await;
    assert_eq!(config, None);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn paths_are_expanded() {
    let git = Repo::new("config-path", HashAlgo::Sha1);
    git.write(
        ".gitconfig",
        b"[a]\nhome = ~/x\nroot = ~root/x\nplain = x\ngone = :(optional)~/x\nbad = ~no-such-user/x\n",
    );
    let (config, env) = (compare(&git).await.unwrap(), env(&git).unwrap());
    for name in ["home", "root", "plain"] {
        let key = format!("a.{name}");
        let expected = git.git(&["config", "--type=path", &key]);
        let path = config.path(&key, &env).await.unwrap().unwrap();
        // The test's home directory ends in a slash.
        let same = path == Path::new(&expected);
        assert!(same, "{path:?} {expected}");
    }
    let gone = config.path("a.gone", &env).await;
    assert_eq!(gone, Ok(None));
    let bad = config.path("a.bad", &env).await;
    assert!(bad.is_err());
}
