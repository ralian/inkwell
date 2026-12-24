//! Tests of `ident` and commit messages against the installed `git`.
#![cfg(unix)]

mod common;

use std::ffi::OsString;

use common::repo::Repo;
use inkwell::commit::strip_space;
use inkwell::config::{Config, ConfigEnv};
use inkwell::hash::HashAlgo;
use inkwell::ident::{Ident, IdentEnv, Role};

const KEYS: [&str; 7] = [
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
    "EMAIL",
];

/// What git makes of these variables and settings, or `None` if it fails.
/// Variables that are not given are not set.
fn git_ident(git: &Repo, role: &str, vars: &[(&str, &str)]) -> Option<String> {
    let unset = KEYS
        .iter()
        .filter(|key| !vars.iter().any(|(k, _)| k == *key));
    let unset = unset.flat_map(|key| ["-u", key]);
    let set: Vec<_> = vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let var = format!("GIT_{role}_IDENT");
    let args: Vec<_> = unset
        .chain(set.iter().map(String::as_str))
        .chain(["git", "var", &var])
        .collect();
    let args: Vec<_> = args
        .iter()
        .map(|arg| format!("'{}'", arg.replace('\'', "'\\''")))
        .collect();
    let alias = format!("alias.x=!env {}", args.join(" "));
    let output = git.try_git(&["-c", &alias, "x"], b"");
    let text = String::from_utf8(output.stdout).unwrap();
    output.status.success().then(|| text.trim_end().to_owned())
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn identities_match_git() {
    let git = Repo::new("ident", HashAlgo::Sha1);
    let name = ("GIT_AUTHOR_NAME", "Env");
    let email = ("GIT_AUTHOR_EMAIL", "env@x");
    let date = ("GIT_AUTHOR_DATE", "@5 +0000");
    let settings = [
        "",
        "[user]\nname = User\nemail = user@x\n",
        "[user]\nname = User\nemail = user@x\n[author]\nname = Author\n",
        "[user]\nname = User\n[author]\nemail = a@x\n",
        "[committer]\nname = C\nemail = c@x\n",
        "[user]\nname = User\nemail =\n",
        "[user]\nname =\nemail = user@x\n",
        "[user]\nname = \" .,Us<e>r;: \"\nemail = <user@x>\n",
        "[user]\nname = \",;\"\nemail = user@x\n",
        "[user]\nuseConfigOnly\nname = User\n",
        "[user]\nname\n",
    ];
    let variables = [
        vec![date],
        vec![date, name, email],
        vec![date, email],
        vec![date, name, ("EMAIL", " mail@x ")],
        vec![date, ("GIT_AUTHOR_NAME", ""), email],
        vec![date, name, ("GIT_AUTHOR_EMAIL", "")],
        vec![
            name,
            email,
            ("GIT_AUTHOR_DATE", "2008-02-14 20:30:45 -0530"),
        ],
        vec![name, email, ("GIT_AUTHOR_DATE", "2008-02-14 20:30:45")],
        vec![name, email, ("GIT_AUTHOR_DATE", "1700000000")],
        vec![name, email, ("GIT_AUTHOR_DATE", "@1700000000")],
        vec![
            name,
            email,
            ("GIT_AUTHOR_DATE", "Thu, 14 Jul 2008 20:30:45 +0200"),
        ],
        vec![name, email, ("GIT_AUTHOR_DATE", "yesterday")],
    ];
    for setting in settings {
        git.write(".gitconfig", setting.as_bytes());
        let env = ConfigEnv {
            global: vec![git.path(".gitconfig")],
            ..ConfigEnv::default()
        };
        let config = Config::read(&env, None).await.unwrap();
        for vars in &variables {
            for (role, name) in [(Role::Author, "AUTHOR"), (Role::Committer, "COMMITTER")] {
                // The same variables, for the other role.
                let vars: Vec<_> = vars
                    .iter()
                    .map(|(k, v)| (k.replace("AUTHOR", name), *v))
                    .collect();
                let vars: Vec<_> = vars.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                let var = |key: &str| {
                    let found = vars.iter().find(|(k, _)| *k == key);
                    found.map(|(_, value)| OsString::from(value))
                };
                let env = IdentEnv::from_vars(var).await;
                let ours = Ident::new(role, &config, &env, 5);
                let ours = ours.map(|ident| String::from_utf8(ident.line()).unwrap());
                let theirs = git_ident(&git, name, &vars);
                let guessed = env.mail_host.is_none() && ours.is_err();
                if !guessed || theirs.is_none() {
                    assert_eq!(
                        ours.as_ref().ok(),
                        theirs.as_ref(),
                        "{setting} {vars:?} {ours:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn stripspace_matches_git() {
    let git = Repo::new("stripspace", HashAlgo::Sha1);
    for text in [
        "",
        "\n",
        " \n\t\n",
        "a",
        "a\n",
        "\n\na \t\n\n\n b\n\n",
        "#x\n\na\n#y\n\n#z\n\nb",
        " #a\n\r\nb\r\n",
        "a\n \n#c\n \nb",
        "a\x0c\n\x0c\nb",
    ] {
        for (comment, args) in [
            (None, &["stripspace"][..]),
            (Some(&b"#"[..]), &["stripspace", "-s"]),
        ] {
            let theirs = git.try_git(args, text.as_bytes()).stdout;
            assert_eq!(strip_space(text.as_bytes(), comment), theirs, "{text:?}");
        }
    }
}
