//! `inkwell::hook`, blocking under `sync` and on tokio under `async`. The
//! tests of `ink` compare hooks with those of git.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use common::repo::Repo;
use inkwell::hash::HashAlgo;
use inkwell::hook::{HookInput, HookRun, Hooks};
use inkwell::refs::{Change, Expected, RefError, RefStore, RefUpdate, RefValue};
use inkwell::setup::{Discovered, SetupEnv};

fn write_hook(git: &Repo, event: &str, script: &str) {
    git.write("new-hook", script.as_bytes());
    let mode = PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(git.path("new-hook"), mode).unwrap();
    // `cp` leaves no file open for writing in this process.
    let mut copy = std::process::Command::new("cp");
    let file = git.path(".git/hooks").join(event);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    assert!(
        copy.arg(git.path("new-hook"))
            .arg(file)
            .status()
            .unwrap()
            .success()
    );
}

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> (Discovered, Hooks) {
    let home = |name: &str| (name == "HOME").then(|| git.path("").into());
    let env = SetupEnv::from_vars(home).unwrap();
    let found = Discovered::find(&git.path(""), &env).await.unwrap();
    let hooks = Hooks::from_config(&found, &env.config).await.unwrap();
    (found, hooks)
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn hooks_get_their_input() {
    let git = Repo::new("hook-input", HashAlgo::Sha1);
    let script = "#!/bin/sh\n{ echo \"$1 $X $Y\"; cat; } >seen\nexit 2\n";
    write_hook(&git, "update", script);
    let (_, mut hooks) = open(&git).await;
    hooks.set_env("X", "x");
    let input = HookInput {
        env: vec![("Y".into(), "y".into())],
        stdin: b"text".to_vec(),
        ..HookInput::new(["one"])
    };
    let run = hooks.run("update", input).await;
    let expected = HookRun {
        ran: true,
        failed: true,
        problems: Vec::new(),
    };
    assert_eq!(run, expected);
    assert_eq!(std::fs::read(git.path("seen")).unwrap(), b"one x y\ntext");
    let run = hooks.run("pre-push", HookInput::default()).await;
    assert_eq!(run, HookRun::default());
    // More than fits into a pipe, for a hook that does not read.
    write_hook(&git, "update", "#!/bin/sh\n");
    let input = HookInput {
        stdin: vec![b'x'; 1 << 20],
        ..HookInput::default()
    };
    let run = hooks.run("update", input).await;
    assert!(!run.failed, "{run:?}");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn a_hook_can_refuse_ref_updates() {
    let git = Repo::new("hook-refs", HashAlgo::Sha1);
    git.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    let head = git.git(&["rev-parse", "HEAD"]);
    let oid = git.oid(head.trim_end());
    let script = "#!/bin/sh\n{ echo \"$1\"; cat; } >>log\n! grep -q refused log\n";
    write_hook(&git, "reference-transaction", script);
    let (found, hooks) = open(&git).await;
    let repo = found.open().await.unwrap().with_hooks(Arc::new(hooks));
    let id = RefValue::Id(oid);
    let zeros = "0".repeat(40);
    let hex = oid.to_string();
    let take_log = || {
        let log = std::fs::read_to_string(git.path("log")).unwrap();
        std::fs::remove_file(git.path("log")).unwrap();
        log
    };

    let set = |name: &str| RefUpdate::new(name, Change::Set(id.clone()), None);
    let updates = [
        set("refs/heads/a").expecting(Expected::Missing),
        RefUpdate::new("refs/heads/none", Change::Delete, None),
        RefUpdate::new(
            "refs/heads/s",
            Change::Set(RefValue::Symbolic(b"refs/heads/a".to_vec())),
            None,
        ),
        RefUpdate::new("refs/heads/main", Change::Verify, None)
            .expecting(Expected::Value(id.clone())),
    ];
    repo.update_refs(&updates).await.unwrap();
    let lines = format!(
        "{zeros} {hex} refs/heads/a\n{zeros} {zeros} refs/heads/none\n\
         {zeros} ref:refs/heads/a refs/heads/s\n{hex} {zeros} refs/heads/main\n"
    );
    let phases = ["preparing", "prepared", "committed"];
    let expected = phases.map(|phase| format!("{phase}\n{lines}"));
    assert_eq!(take_log(), expected.concat());

    let error = repo.update_refs(&[set("refs/heads/refused")]).await;
    assert!(matches!(
        error,
        Err(RefError::Hook {
            phase: "preparing",
            ..
        })
    ));
    let refused = repo.read_ref(b"refs/heads/refused").await.unwrap();
    assert_eq!(refused, None);
    assert!(take_log().contains("aborted\n"));
    // What is wrong is found before the second phase.
    let exists = set("refs/heads/a").expecting(Expected::Missing);
    let error = repo.update_refs(&[exists]).await;
    assert!(matches!(error, Err(RefError::Exists { .. })));
    assert!(take_log().starts_with("preparing\n"));
    repo.update_refs(&[]).await.unwrap();
    assert!(!git.path("log").exists());
}
