//! `inkwell::refs`: reading and changing refs next to the installed `git`.
//! Most tests make the same change with both, in two repositories, and
//! compare the files. Each runs blocking under `sync` and on tokio under
//! `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test refs
//! cargo test -p inkwell-vcs --test refs --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use common::Rng;
use common::repo::Repo;
use inkwell::hash::{HashAlgo, ObjectId};
use inkwell::lockfile::Retry;
use inkwell::refs::*;

const NAMES: [&str; 6] = [
    "refs/heads/main",
    "refs/heads/a",
    "refs/heads/a/b",
    "refs/heads/dir/x",
    "refs/tags/v1",
    "refs/other/deep/er",
];

/// A repository with three commits, `ids`, and no refs but `HEAD`.
struct Fixture {
    git: Repo,
    ids: Vec<ObjectId>,
}

impl Fixture {
    fn new(name: &str, algo: HashAlgo) -> Self {
        let git = Repo::new(name, algo);
        let tree = git.git_stdin(&["mktree"], b"");
        let ids = ["one", "two", "three"].map(|message| {
            let date = "A <a@b> 1700000000 +0000";
            let text = format!("tree {tree}\nauthor {date}\ncommitter {date}\n\n{message}\n");
            git.git_stdin(
                &["hash-object", "-t", "commit", "-w", "--stdin"],
                text.as_bytes(),
            )
        });
        let ids = ids.iter().map(|hex| git.oid(hex)).collect();
        Self { git, ids }
    }

    #[maybe_async::maybe_async]
    async fn store(&self) -> FileRefStore {
        self.store_with(FileRefOptions::default()).await
    }

    #[maybe_async::maybe_async]
    async fn store_with(&self, options: FileRefOptions) -> FileRefStore {
        let algo = self.ids[0].hash_algo().unwrap();
        FileRefStore::open(&self.git.path(".git"), algo, options)
            .await
            .unwrap()
    }

    /// Every file and directory that has to do with refs. Times in reflogs
    /// are left out.
    fn state(&self) -> BTreeMap<String, String> {
        let mut state = BTreeMap::new();
        let top = self.git.path(".git");
        for name in ["HEAD", "packed-refs", "refs", "logs", "ALIAS"] {
            add_state(&top, name, &mut state);
        }
        let locks = std::fs::read_dir(&top).unwrap();
        let locks = locks.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        assert!(!locks.into_iter().any(|name| name.contains("lock")));
        state
    }
}

/// The files must be the same. Git can leave empty directories behind when it
/// refuses an update; we must not leave any that it does not.
fn assert_same(ours: &Fixture, theirs: &Fixture, context: &str) {
    let (mut ours, mut theirs) = (ours.state(), theirs.state());
    let extra: Vec<_> = ours
        .keys()
        .filter(|name| !theirs.contains_key(*name))
        .collect();
    assert!(extra.is_empty(), "{context}: {extra:?}");
    ours.retain(|name, _| !name.ends_with('/'));
    theirs.retain(|name, _| !name.ends_with('/'));
    assert_eq!(ours, theirs, "{context}");
}

fn add_state(top: &Path, name: &str, state: &mut BTreeMap<String, String>) {
    let path = top.join(name);
    if path.is_dir() {
        state.insert(format!("{name}/"), String::new());
        for entry in std::fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap().file_name().into_string().unwrap();
            add_state(top, &format!("{name}/{entry}"), state);
        }
    } else if let Ok(text) = std::fs::read_to_string(&path) {
        let text = if name.starts_with("logs/") {
            text.lines().map(without_time).collect()
        } else {
            text
        };
        state.insert(name.to_owned(), text);
    }
}

fn without_time(line: &str) -> String {
    let (start, rest) = line.split_once("> ").unwrap();
    let message = rest.split_once('\t').map_or("", |(_, message)| message);
    format!("{start}>\t{message}\n")
}

fn log(message: &str) -> Option<RefLog> {
    Some(RefLog {
        committer: b"A <a@example.com> 1700000000 +0100".to_vec(),
        message: message.into(),
        create: false,
    })
}

fn set(name: &str, oid: ObjectId) -> RefUpdate {
    RefUpdate::new(name, Change::Set(RefValue::Id(oid)), log("set"))
}

fn point(name: &str, target: &str) -> RefUpdate {
    let value = RefValue::Symbolic(target.into());
    RefUpdate {
        follow: false,
        ..RefUpdate::new(name, Change::Set(value), log("point"))
    }
}

fn delete(name: &str) -> RefUpdate {
    RefUpdate::new(name, Change::Delete, log("delete"))
}

fn at(oid: ObjectId) -> Expected {
    Expected::Value(RefValue::Id(oid))
}

/// Random transactions, by git and by us, must be accepted or refused alike
/// and leave the same files.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn updates_match_git() {
    for (algo, seed) in [(HashAlgo::Sha1, 11), (HashAlgo::Sha256, 12)] {
        let ours = Fixture::new("refs-ours", algo);
        let theirs = Fixture::new("refs-theirs", algo);
        let store = ours.store().await;
        let ids = &ours.ids;
        let null = algo.null_oid();
        let mut rng = Rng::new(seed);
        let mut refused = 0;
        for step in 0..150 {
            if step % 9 == 8 {
                for repo in [&ours, &theirs] {
                    repo.git.git(&["pack-refs", "--all"]);
                }
            }
            if step % 13 == 12 {
                let targets = ["refs/heads/main", "refs/heads/a", "refs/heads/unborn"];
                let target = targets[rng.below(3)];
                let name = ["HEAD", "refs/heads/alias"][rng.below(2)];
                store.update_refs(&[point(name, target)]).await.unwrap();
                theirs
                    .git
                    .git(&["symbolic-ref", "-m", "point", name, target]);
                assert_same(&ours, &theirs, &format!("step {step}: {name} {target}"));
            }
            let mut input = String::from("start\n");
            let mut updates = Vec::new();
            for _ in 0..1 + rng.below(3) {
                let name = match rng.below(NAMES.len() + 2) {
                    0 => "HEAD",
                    1 => "refs/heads/alias",
                    n => NAMES[n - 2],
                };
                let follow = name.starts_with("refs/heads/a") || rng.below(4) != 0;
                // Replacing HEAD itself would end the interesting cases.
                let follow = follow || name == "HEAD";
                if !follow {
                    input.push_str("option no-deref\n");
                }
                let new = ids[rng.below(ids.len())];
                let expected = match rng.below(5) {
                    0 => Expected::Missing,
                    1 => at(ids[rng.below(ids.len())]),
                    _ => Expected::Any,
                };
                let old = match &expected {
                    Expected::Any => String::new(),
                    Expected::Missing => format!(" {null}"),
                    Expected::Value(value) => format!(" {value}"),
                };
                let update = if rng.below(3) == 0 && expected != Expected::Missing {
                    input.push_str(&format!("delete {name}{old}\n"));
                    delete(name)
                } else {
                    input.push_str(&format!("update {name} {new}{old}\n"));
                    set(name, new)
                };
                updates.push(RefUpdate {
                    follow,
                    log: log("change"),
                    ..update.expecting(expected)
                });
            }
            input.push_str("commit\n");
            let result = store.update_refs(&updates).await;
            let args = ["update-ref", "-m", "change", "--stdin"];
            let output = theirs.git.try_git(&args, input.as_bytes());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                result.is_ok(),
                output.status.success(),
                "step {step}: {input}{result:?}\n{stderr}"
            );
            refused += usize::from(result.is_err());
            assert_same(&ours, &theirs, &format!("step {step}: {input}{stderr}"));
        }
        assert!((30..120).contains(&refused), "{refused} refused");

        // Both read the result alike.
        let listed = store.list_refs(b"").await.unwrap();
        assert!(listed.problems.is_empty(), "{:?}", listed.problems);
        let mut lines = Vec::new();
        for found in &listed.refs {
            let resolved = resolve_ref(&store, &found.name).await.unwrap();
            if let Some(oid) = resolved.oid {
                lines.push(format!("{oid} {}", String::from_utf8_lossy(&found.name)));
            }
        }
        // It fails if there are none.
        let shown = ours.git.try_git(&["show-ref"], b"").stdout;
        let shown = String::from_utf8(shown).unwrap();
        assert_eq!(shown.lines().collect::<Vec<_>>(), lines);
        // A ref that leads nowhere is an error to both or neither.
        let fsck = |repo: &Fixture| repo.git.try_git(&["fsck", "--strict"], b"").status;
        assert_eq!(fsck(&ours).code(), fsck(&theirs).code());
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn listing_merges_loose_and_packed() {
    let fixture = Fixture::new("refs-list", HashAlgo::Sha1);
    let (git, ids) = (&fixture.git, &fixture.ids);
    let hex: Vec<_> = ids.iter().map(ObjectId::to_string).collect();
    for name in ["refs/heads/main", "refs/heads/man", "refs/heads/m/a"] {
        git.git(&["update-ref", name, &hex[0]]);
    }
    git.git(&["tag", "-a", "-m", "tag", "v1", &hex[1]]);
    git.git(&["pack-refs", "--all"]);
    git.git(&["update-ref", "refs/heads/main", &hex[2]]);
    git.git(&["symbolic-ref", "refs/remotes/o/HEAD", "refs/remotes/o/main"]);

    let store = fixture.store().await;
    let list = store.list_refs(b"").await.unwrap();
    assert!(list.problems.is_empty());
    let names = |list: &RefList| {
        let names = list.refs.iter().map(|found| found.name.clone());
        names
            .map(|n| String::from_utf8(n).unwrap())
            .collect::<Vec<_>>()
    };
    let all = [
        "refs/heads/m/a",
        "refs/heads/main",
        "refs/heads/man",
        "refs/remotes/o/HEAD",
        "refs/tags/v1",
    ];
    assert_eq!(names(&list), all);
    assert_eq!(list.refs[1].value, RefValue::Id(ids[2]));
    assert_eq!(list.refs[2].value, RefValue::Id(ids[0]));
    let target = RefValue::Symbolic(b"refs/remotes/o/main".to_vec());
    assert_eq!(list.refs[3].value, target);
    assert_eq!(list.refs[4].peeled, Some(ids[1]));

    for (prefix, expected) in [
        ("re", &all[..]),
        ("refs/", &all),
        ("refs/heads/ma", &all[1..3]),
        ("refs/heads/m/", &all[..1]),
        ("refs/heads", &all[..3]),
        ("refs/heads/main", &all[1..2]),
        ("refs/heads/main/", &[]),
        ("refs/../refs/", &[]),
        ("HEAD", &[]),
        ("logs/", &[]),
    ] {
        let list = store.list_refs(prefix.as_bytes()).await.unwrap();
        assert_eq!(names(&list), expected, "{prefix}");
        assert!(list.problems.is_empty());
    }

    // A repack by git is noticed.
    git.git(&["update-ref", "-d", "refs/heads/man"]);
    git.git(&["pack-refs", "--all"]);
    let man = store.read_ref(b"refs/heads/man").await.unwrap();
    assert_eq!(man, None);
    let main = store.read_ref(b"refs/heads/main").await.unwrap();
    assert_eq!(main, Some(RefValue::Id(ids[2])));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn refusals_say_why_and_change_nothing() {
    let fixture = Fixture::new("refs-refuse", HashAlgo::Sha1);
    let (git, ids) = (&fixture.git, &fixture.ids);
    let store = fixture.store().await;
    let start = [
        set("refs/heads/main", ids[0]),
        set("refs/heads/a/b", ids[0]),
    ];
    store.update_refs(&start).await.unwrap();
    git.git(&["pack-refs", "--all"]);
    store
        .update_refs(&[set("refs/heads/loose/b", ids[0])])
        .await
        .unwrap();
    git.write(".git/refs/heads/broken", b"nonsense\n");
    git.write(
        ".git/refs/heads/bad name",
        format!("{}\n", ids[0]).as_bytes(),
    );
    git.write(".git/refs/heads/escape", b"ref: refs/../../outside\n");
    let before = fixture.state();

    // A valid update comes first each time and must not happen either.
    let good = || set("refs/heads/good", ids[1]);
    let main = || set("refs/heads/main", ids[1]);
    let symbolic = Expected::Value(RefValue::Symbolic(b"refs/heads/x".to_vec()));
    type Check = fn(&RefError) -> bool;
    let cases: Vec<(RefUpdate, Check)> = vec![
        (
            set("refs/heads/a", ids[1]),
            |e| matches!(e, RefError::Conflict { other, .. } if other == b"refs/heads/a/b"),
        ),
        (
            set("refs/heads/loose", ids[1]),
            |e| matches!(e, RefError::Conflict { other, .. } if other == b"refs/heads/loose/b"),
        ),
        (
            set("refs/heads/main/x", ids[1]),
            |e| matches!(e, RefError::Conflict { other, .. } if other == b"refs/heads/main"),
        ),
        (
            set("refs/heads/loose/b/c", ids[1]),
            |e| matches!(e, RefError::Conflict { other, .. } if other == b"refs/heads/loose/b"),
        ),
        (set("refs/heads/good/x", ids[1]), |e| {
            matches!(e, RefError::Conflict { .. })
        }),
        (good(), |e| matches!(e, RefError::Duplicate { .. })),
        (main().expecting(Expected::Missing), |e| {
            matches!(e, RefError::Exists { .. })
        }),
        (main().expecting(at(ids[2])), |e| {
            matches!(e, RefError::Changed { .. })
        }),
        (main().expecting(symbolic), |e| {
            matches!(e, RefError::Changed { .. })
        }),
        (set("refs/heads/new", ids[1]).expecting(at(ids[0])), |e| {
            matches!(e, RefError::Missing { .. })
        }),
        (set("refs/heads/broken", ids[1]), |e| {
            matches!(e, RefError::Broken { .. })
        }),
        (set("refs/heads/escape", ids[1]), |e| {
            matches!(e, RefError::Broken { .. })
        }),
        (set("refs/heads/bad name", ids[1]), |e| {
            matches!(e, RefError::InvalidName { .. })
        }),
        (delete("refs/heads/../../config"), |e| {
            matches!(e, RefError::InvalidName { .. })
        }),
        (set("config", ids[1]), |e| {
            matches!(e, RefError::InvalidName { .. })
        }),
        (set("MERGE_HEAD", ids[1]), |e| {
            matches!(e, RefError::InvalidUpdate { .. })
        }),
        (set("refs/heads/x", HashAlgo::Sha1.null_oid()), |e| {
            matches!(e, RefError::InvalidUpdate { .. })
        }),
        (set("refs/heads/x", HashAlgo::Sha256.null_oid()), |e| {
            matches!(e, RefError::InvalidUpdate { .. })
        }),
        (point("HEAD", "ALIAS"), |e| {
            matches!(e, RefError::InvalidUpdate { .. })
        }),
        (point("HEAD", "refs/heads/a..b"), |e| {
            matches!(e, RefError::InvalidName { .. })
        }),
    ];
    for (update, check) in cases {
        let error = store.update_refs(&[good(), update]).await.unwrap_err();
        assert!(check(&error), "{error:?}");
        assert!(!error.to_string().is_empty());
        assert_eq!(fixture.state(), before, "{error}");
    }
    let committer = RefLog {
        committer: b"A <a@b>".to_vec(),
        ..log("").unwrap()
    };
    let mut update = good();
    update.log = Some(committer);
    let error = store.update_refs(&[update]).await.unwrap_err();
    assert!(matches!(error, RefError::InvalidUpdate { .. }));

    // Reading tells about damaged refs; one of them can still be deleted.
    let broken = store.read_ref(b"refs/heads/broken").await;
    assert!(matches!(broken, Err(RefError::Broken { .. })));
    let list = store.list_refs(b"refs/heads/").await.unwrap();
    assert_eq!((list.refs.len(), list.problems.len()), (3, 3));
    store
        .update_refs(&[delete("refs/heads/bad name")])
        .await
        .unwrap();
    assert!(!git.path(".git/refs/heads/bad name").exists());
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn locks_are_respected() {
    let fixture = Fixture::new("refs-lock", HashAlgo::Sha1);
    let (git, ids) = (&fixture.git, &fixture.ids);
    let options = FileRefOptions {
        ref_lock_retry: Retry::Once,
        packed_lock_retry: Retry::Once,
        ..FileRefOptions::default()
    };
    let store = fixture.store_with(options).await;
    store.update_refs(&[set("HEAD", ids[0])]).await.unwrap();
    git.git(&["pack-refs", "--all"]);
    for (lock, update) in [
        ("refs/heads/main.lock", set("HEAD", ids[1])),
        ("HEAD.lock", set("HEAD", ids[1])),
        ("HEAD.lock", set("refs/heads/main", ids[1])),
        ("packed-refs.lock", delete("refs/heads/main")),
    ] {
        let lock = format!(".git/{lock}");
        git.write(&lock, b"");
        let error = store.update_refs(&[update]).await.unwrap_err();
        assert!(
            matches!(&error, RefError::Locked { error, .. } if error.is_held()),
            "{error:?}"
        );
        assert!(git.path(&lock).exists());
        std::fs::remove_file(git.path(&lock)).unwrap();
        let main = store.read_ref(b"refs/heads/main").await.unwrap();
        assert_eq!(main, Some(RefValue::Id(ids[0])));
    }
}

/// Threads move one branch by compare-and-swap while git packs it. No update
/// may be lost, and the branch must never seem to be missing.
#[cfg(feature = "sync")]
#[test]
fn concurrent_updates_are_not_lost() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const THREADS: usize = 4;
    const MOVES: usize = 40;
    let fixture = Fixture::new("refs-race", HashAlgo::Sha1);
    let (git, ids) = (&fixture.git, &fixture.ids);
    let name = "refs/heads/main";
    let options = FileRefOptions {
        ref_lock_retry: Retry::For(std::time::Duration::from_secs(20)),
        ..FileRefOptions::default()
    };
    let shared = fixture.store_with(options);
    shared.update_refs(&[set(name, ids[0])]).unwrap();
    let done = AtomicBool::new(false);
    let retries = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let movers: Vec<_> = (0..THREADS)
            .map(|thread| {
                let own = fixture.store_with(options);
                let (shared, retries) = (&shared, &retries);
                scope.spawn(move || {
                    let store = if thread % 2 == 0 { shared } else { &own };
                    let mut moved = 0;
                    while moved < MOVES {
                        let Some(RefValue::Id(old)) = store.read_ref(name.as_bytes()).unwrap()
                        else {
                            panic!("the branch is missing");
                        };
                        let position = ids.iter().position(|id| *id == old).unwrap();
                        let next = ids[(position + 1) % ids.len()];
                        match store.update_refs(&[set(name, next).expecting(at(old))]) {
                            Ok(()) => moved += 1,
                            Err(RefError::Changed { .. }) => {
                                retries.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(e) => panic!("{e}"),
                        }
                    }
                })
            })
            .collect();
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                // It may give up on a lock that we hold.
                git.try_git(&["pack-refs", "--all"], b"");
            }
        });
        let results: Vec<_> = movers.into_iter().map(|mover| mover.join()).collect();
        done.store(true, Ordering::Relaxed);
        assert!(results.iter().all(Result::is_ok));
    });
    let entries = shared.read_reflog(name.as_bytes()).unwrap().unwrap();
    assert_eq!(entries.len(), 1 + THREADS * MOVES);
    assert!(entries.windows(2).all(|pair| pair[0].new == pair[1].old));
    assert!(retries.load(Ordering::Relaxed) > 0, "the threads never met");
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn symbolic_refs() {
    let fixture = Fixture::new("refs-symbolic", HashAlgo::Sha1);
    let (git, ids) = (&fixture.git, &fixture.ids);
    let store = fixture.store().await;
    let unborn = resolve_ref(&store, b"HEAD").await.unwrap();
    assert_eq!(unborn.name, b"refs/heads/main");
    assert_eq!(unborn.oid, None);

    // A commit moves the branch and is logged for HEAD.
    let first = set("HEAD", ids[0]).expecting(Expected::Missing);
    store.update_refs(&[first]).await.unwrap();
    assert_eq!(git.git(&["rev-parse", "main"]), ids[0].to_string());
    for name in ["HEAD", "refs/heads/main"] {
        let entries = store.read_reflog(name.as_bytes()).await.unwrap().unwrap();
        assert_eq!(entries.len(), 1, "{name}");
        assert_eq!(entries[0].old, HashAlgo::Sha1.null_oid());
        assert_eq!(entries[0].new, ids[0]);
        assert_eq!(entries[0].committer, b"A <a@example.com>");
        assert_eq!(
            (entries[0].time, entries[0].time_zone),
            (1_700_000_000, 100)
        );
        assert_eq!(entries[0].message, b"set");
    }
    assert_eq!(git.git(&["reflog", "--format=%gs"]), "set");
    let none = store.read_reflog(b"refs/heads/none").await.unwrap();
    assert_eq!(none, None);

    // Verifying changes nothing, not even the reflog.
    let before = fixture.state();
    let verify = RefUpdate::new("HEAD", Change::Verify, log("verify"));
    let results = [
        store
            .update_refs(&[verify.clone().expecting(at(ids[0]))])
            .await,
        store
            .update_refs(&[verify.clone().expecting(at(ids[1]))])
            .await,
        store.update_refs(&[]).await,
    ];
    assert!(results[0].is_ok() && results[1].is_err() && results[2].is_ok());
    assert_eq!(fixture.state(), before);

    // `old_target`, and detaching.
    let target = |name: &str| Expected::Value(RefValue::Symbolic(name.into()));
    let moved = point("HEAD", "refs/heads/x").expecting(target("refs/heads/y"));
    let moved = store.update_refs(&[moved]).await;
    assert!(matches!(moved, Err(RefError::Changed { .. })));
    let detach = RefUpdate {
        follow: false,
        ..set("HEAD", ids[1]).expecting(target("refs/heads/main"))
    };
    store.update_refs(&[detach]).await.unwrap();
    assert_eq!(git.git(&["rev-parse", "HEAD"]), ids[1].to_string());
    assert_eq!(git.git(&["rev-parse", "main"]), ids[0].to_string());

    // Loops end, and git's symbolic links are read.
    let circle = [point("refs/x/a", "refs/x/b"), point("refs/x/b", "refs/x/a")];
    store.update_refs(&circle).await.unwrap();
    let circle = resolve_ref(&store, b"refs/x/a").await;
    assert!(matches!(circle, Err(RefError::TooDeep { .. })));
    let through = store.update_refs(&[set("refs/x/a", ids[0])]).await;
    assert!(matches!(through, Err(RefError::Duplicate { .. })));
    std::os::unix::fs::symlink("refs/heads/main", git.path(".git/ALIAS")).unwrap();
    let alias = store.read_ref(b"ALIAS").await.unwrap();
    assert_eq!(alias, Some(RefValue::Symbolic(b"refs/heads/main".to_vec())));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn reflogs_follow_the_settings() {
    let fixture = Fixture::new("refs-reflog", HashAlgo::Sha1);
    let ids = &fixture.ids;
    let logged = |name: &str| fixture.git.path(&format!(".git/logs/{name}")).exists();
    for (log_refs, branch, tag) in [
        (LogRefs::None, false, false),
        (LogRefs::Normal, true, false),
        (LogRefs::Always, true, true),
    ] {
        let options = FileRefOptions {
            log_refs,
            ..FileRefOptions::default()
        };
        let store = fixture.store_with(options).await;
        let updates = [set("refs/heads/x", ids[0]), set("refs/tags/x", ids[0])];
        store.update_refs(&updates).await.unwrap();
        assert_eq!(
            (logged("refs/heads/x"), logged("refs/tags/x")),
            (branch, tag)
        );
        let updates = [delete("refs/heads/x"), delete("refs/tags/x")];
        store.update_refs(&updates).await.unwrap();
        assert_eq!(
            (logged("refs/heads/x"), logged("refs/tags/x")),
            (false, false)
        );
    }
    let store = fixture.store().await;
    let mut forced = set("refs/tags/y", ids[0]);
    forced.log.as_mut().unwrap().create = true;
    let mut silent = set("refs/heads/y", ids[0]);
    silent.log = None;
    store.update_refs(&[forced, silent]).await.unwrap();
    assert!(logged("refs/tags/y") && !logged("refs/heads/y"));
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn unsupported_repositories_are_refused() {
    let git = Repo::new("refs-unsupported", HashAlgo::Sha1);
    let options = FileRefOptions::default();
    let missing = FileRefStore::open(&git.path("none"), HashAlgo::Sha1, options).await;
    assert_eq!(missing.err().unwrap().kind(), ErrorKind::NotFound);
    git.git(&["init", "-q", "--ref-format=reftable", "tables"]);
    let tables = FileRefStore::open(&git.path("tables/.git"), HashAlgo::Sha1, options).await;
    assert_eq!(tables.err().unwrap().kind(), ErrorKind::Unsupported);
    git.git(&["commit", "-q", "--allow-empty", "-m", "one"]);
    git.git(&["worktree", "add", "-q", "linked"]);
    let linked = git.path(".git/worktrees/linked");
    let linked = FileRefStore::open(&linked, HashAlgo::Sha1, options).await;
    assert_eq!(linked.err().unwrap().kind(), ErrorKind::Unsupported);
}

/// Generated names, against `git check-ref-format`.
#[test]
fn name_rules_match_git() {
    let git = Repo::new("refs-names", HashAlgo::Sha1);
    let parts = [
        "a", "/", ".", "..", "@", "{", "@{", ".lock", "*", " ", "~", "\\", "\x7f", "\x01", "é",
        "-", "refs", "[", ":",
    ];
    let mut rng = Rng::new(7);
    let mut names: Vec<String> = [
        "@", "a", "a/b", "a/b.lock", "a.lock/b", "a/b.", "a./b", "a//b",
    ]
    .map(str::to_owned)
    .into();
    names.extend((0..300).map(|_| {
        let count = 1 + rng.below(4);
        let tail: String = (0..count).map(|_| parts[rng.below(parts.len())]).collect();
        format!("a/{tail}")
    }));
    let mut accepted = 0;
    for name in &names {
        for (option, rules) in [
            ("--no-allow-onelevel", NameRules::default()),
            (
                "--allow-onelevel",
                NameRules {
                    allow_one_level: true,
                    ..NameRules::default()
                },
            ),
            (
                "--refspec-pattern",
                NameRules {
                    refspec_pattern: true,
                    ..NameRules::default()
                },
            ),
        ] {
            let output = git.try_git(&["check-ref-format", option, name], b"");
            let ours = check_refname_format(name.as_bytes(), rules).is_some();
            assert_eq!(ours, output.status.success(), "{option} {name:?}");
            accepted += usize::from(ours);
        }
    }
    assert!((100..800).contains(&accepted), "{accepted}");
}

#[test]
fn unsafe_names() {
    for name in ["refs/a", "refs/a b/c", "HEAD", "refs/a/.b"] {
        assert!(refname_is_safe(name.as_bytes()).is_some(), "{name}");
    }
    for name in [
        "",
        "refs/",
        "refs/a/",
        "refs//a",
        "refs/a/../b",
        "refs/.",
        "head",
        "a/b",
    ] {
        assert!(refname_is_safe(name.as_bytes()).is_none(), "{name}");
    }
}
