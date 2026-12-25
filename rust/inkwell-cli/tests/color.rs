//! Tests of `--color` and what else decides about color.
#![cfg(unix)]

mod common;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::Output;

use common::{INK, Repo, terminal};

fn ink(repo: &Repo, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = repo.command("", INK, args);
    command.envs(env.iter().copied()).output().unwrap()
}

/// Text without color.
fn plain(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let mut parts = text.split("\x1b[");
    let first = parts.next().unwrap().to_owned();
    first
        + &parts
            .map(|part| part.split_once('m').unwrap().1)
            .collect::<String>()
}

fn has_color(output: &Output) -> bool {
    [&output.stdout[..], &output.stderr]
        .concat()
        .contains(&b'\x1b')
}

#[test]
fn color_changes_nothing_else() {
    let repo = Repo::new("color-text");
    repo.write("new", "new");
    repo.stage("gone", "gone");
    std::fs::remove_file(repo.path("gone")).unwrap();
    for args in [
        &["stage", "-n", "."][..],
        &["stage", "missing"],
        &["unstage", "missing"],
        &["switch", "-c", "a..b"],
    ] {
        let without = ink(&repo, args, &[]);
        let with = ink(&repo, &[args, &["--color=always"]].concat(), &[]);
        assert!(!has_color(&without), "{without:?}");
        assert!(has_color(&with), "{with:?}");
        assert_eq!(plain(&with.stdout), plain(&without.stdout));
        assert_eq!(plain(&with.stderr), plain(&without.stderr));
        assert_eq!(with.status, without.status);
    }
    let output = ink(&repo, &["--color=always", "commit", "-m", "one"], &[]);
    let start = "[\x1b[32mmain\x1b[0m (root-commit) \x1b[33m";
    assert!(output.stdout.starts_with(start.as_bytes()), "{output:?}");
}

#[test]
fn settings_have_an_order() {
    let repo = Repo::new("color-order");
    let check = |option: &str, env: &[(&str, &str)], expected| {
        let output = ink(&repo, &[option, "stage", "missing"], env);
        assert_eq!(has_color(&output), expected, "{option} {env:?}: {output:?}");
    };
    let auto = "--color=auto";
    check(auto, &[], false);
    check(auto, &[("CLICOLOR_FORCE", "1")], true);
    repo.git(&["config", "color.ui", "always"]);
    check(auto, &[], true);
    check(auto, &[("NO_COLOR", "1")], false);
    check(auto, &[("CLICOLOR", "0")], false);
    check("--color=never", &[("CLICOLOR_FORCE", "1")], false);
    check("--color=always", &[("NO_COLOR", "1")], true);
    repo.git(&["config", "color.ui", "sometimes"]);
    let error = repo.fail(&["stage", "."], 128);
    assert!(error.contains("color.ui"), "{error}");
}

#[test]
fn a_terminal_gets_color() {
    let repo = Repo::new("color-terminal");
    for (setting, expected) in [("auto", true), ("never", false)] {
        repo.git(&["config", "color.ui", setting]);
        let command = repo.command("", INK, &["stage", "missing"]);
        let session = terminal::run(command, "missing", &[]);
        assert_eq!(session.output.contains('\x1b'), expected, "{session:?}");
    }
}

#[test]
fn paths_keep_their_bytes() {
    let repo = Repo::new("color-bytes");
    let name = b"a\x1b[31m\xff";
    std::fs::write(repo.path("").join(OsStr::from_bytes(name)), "").unwrap();
    for option in ["--color=always", "--color=never"] {
        let output = ink(&repo, &[option, "stage", "-n", "."], &[]);
        let is_there = output.stdout.windows(name.len()).any(|part| part == name);
        assert!(is_there, "{output:?}");
    }
}

#[test]
fn warnings_come_before_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new("color-warnings");
    repo.write("closed/file", "new");
    let mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(repo.path("closed"), mode).unwrap();
    };
    mode(0);
    let is_root = std::fs::read_dir(repo.path("closed")).is_ok();
    let output = ink(&repo, &["stage", "closed/file"], &[]);
    mode(0o755);
    let text = plain(&output.stderr);
    assert!(
        is_root || text.contains("warning: could not read"),
        "{text}"
    );
}
