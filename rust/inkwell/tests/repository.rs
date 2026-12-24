//! `inkwell::repository::Repository`: staging files and writing trees
//! without `git`, which then has to agree with the result. Each test runs
//! blocking under `sync` and on tokio under `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test repository
//! cargo test -p inkwell-vcs --test repository --no-default-features --features async
//! ```
#![cfg(unix)]

mod common;

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Mutex;

use common::repo::Repo;
use inkwell::cache_tree::WriteTreeOptions;
use inkwell::hash::{HashAlgo, ObjectId};
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::odb::{FileStore, ObjectStore, ObjectType, OidPrefix, hash_object};
use inkwell::read_cache::*;
use inkwell::refs::*;
use inkwell::repository::Repository;

#[maybe_async::maybe_async]
async fn open(git: &Repo) -> Repository {
    let config = IndexConfig::default();
    let refs = FileRefOptions::default();
    let (dir, tree) = (git.path(".git"), git.path(""));
    Repository::open(&dir, &tree, git.hash_algo(), config, refs)
        .await
        .unwrap()
}

#[maybe_async::maybe_async]
async fn read<O: ObjectStore, R: RefStore>(repo: &Repository<O, R>) -> IndexState {
    let options = ReadOptions::default();
    IndexState::read(repo.hash_algo(), repo.index_file(), &options)
        .await
        .unwrap()
}

/// Stage files under the lock and write the tree and the index.
#[maybe_async::maybe_async]
async fn stage<O: ObjectStore, R: RefStore>(repo: &Repository<O, R>, names: &[&str]) -> String {
    let lock = hold_locked_index(repo).await.unwrap();
    let mut index = read(repo).await;
    for name in names {
        let options = AddFileOptions::default();
        let added = index.add_file(repo, name.as_bytes(), &options).await;
        assert_eq!(added.unwrap().outcome, AddOutcome::Added, "{name}");
    }
    let options = WriteTreeOptions::default();
    let tree = index.write_tree(repo, &options, None).await.unwrap();
    let options = WriteOptions::default();
    index.write_locked(repo, lock, &options).await.unwrap();
    tree.to_string()
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn staged_files_match_git() {
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        let git = Repo::new("repository-stage", algo);
        let repo = open(&git).await;
        git.write("a", b"");
        git.write("dir/crlf", b"one\r\ntwo\r\n");
        git.write("dir/sub/run", b"#!/bin/sh\n");
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(git.path("dir/sub/run"), mode).unwrap();
        symlink("dir/crlf", git.path("link")).unwrap();

        let tree = stage(&repo, &["link", "dir/sub/run", "a", "dir/crlf"]).await;
        let listed = git.git(&["ls-files", "-s"]);
        assert_eq!(git.git(&["write-tree"]), tree);
        assert_eq!(git.git(&["diff-files"]), "");
        assert_eq!(git.git(&["ls-files", "--others"]), "");
        git.git(&["fsck", "--strict"]);
        assert!(!git.path(".git/index.lock").exists());
        std::fs::remove_file(git.path(".git/index")).unwrap();
        git.git(&["add", "."]);
        assert_eq!(git.git(&["ls-files", "-s"]), listed);

        // On top of a commit whose objects are packed.
        git.git(&["commit", "-q", "-m", "first"]);
        git.git(&["repack", "-adq"]);
        git.write("dir/crlf", b"changed\n");
        git.write("new", b"new\n");
        let tree = stage(&repo, &["dir/crlf", "new"]).await;
        assert_eq!(git.git(&["write-tree"]), tree);
        let status = git.git(&["status", "--porcelain"]);
        assert_eq!(status, "M  dir/crlf\nA  new");
        git.git(&["commit", "-q", "-m", "second"]);
        git.git(&["fsck", "--strict"]);
        assert_eq!(git.git(&["status", "--porcelain"]), "");
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn refresh_compares_contents() {
    let git = Repo::new("repository-refresh", HashAlgo::Sha1);
    let repo = open(&git).await;
    git.write("same", b"same");
    git.write("other", b"1234");
    stage(&repo, &["same", "other"]).await;
    git.age("same");
    git.write("other", b"4321");
    git.age("other");
    let mut index = read(&repo).await;
    let options = RefreshOptions::default();
    let issues = index.refresh(&repo, &options, |_| true).await;
    let lines: Vec<_> = issues.iter().map(|issue| issue.message(false)).collect();
    assert_eq!(lines, [b"other: needs update"]);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn unported_conversions_are_refused() {
    let git = Repo::new("repository-conversions", HashAlgo::Sha1);
    let repo = open(&git).await;
    git.write("a/file", b"text\r\n");
    git.write("b/file", b"text\r\n");
    let options = AddFileOptions::default();
    for (line, reason) in [
        ("filter=lfs", "'lfs'"),
        ("ident", "'ident'"),
        ("working-tree-encoding=UTF-16", "'UTF-16'"),
    ] {
        git.write("a/.gitattributes", format!("* {line}\n").as_bytes());
        let mut index = IndexState::new(HashAlgo::Sha1);
        let error = index.add_file(&repo, b"a/file", &options).await;
        let error = error.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.to_string().contains(reason), "{error}");
        index.add_file(&repo, b"b/file", &options).await.unwrap();
    }
    for line in [
        "-filter -ident",
        "working-tree-encoding=utf8",
        "!filter diff=x",
    ] {
        git.write("a/.gitattributes", format!("* {line}\n").as_bytes());
        let mut index = IndexState::new(HashAlgo::Sha1);
        index.add_file(&repo, b"a/file", &options).await.unwrap();
        let theirs = git.git(&["hash-object", "a/file"]);
        assert_eq!(index.entries()[0].oid, git.oid(theirs.trim_end()));
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn submodules_are_refused() {
    let git = Repo::new("repository-submodule", HashAlgo::Sha1);
    let repo = open(&git).await;
    git.write("plain/file", b"");
    git.write("sub/file", b"");
    git.git(&["init", "-q", "sub"]);
    git.git(&["-C", "sub", "add", "."]);
    git.git(&["-C", "sub", "commit", "-q", "-m", "one"]);
    let options = AddFileOptions::default();
    let mut index = IndexState::new(HashAlgo::Sha1);
    let plain = index.add_file(&repo, b"plain", &options).await;
    assert_eq!(plain.unwrap_err().kind(), ErrorKind::NotFound);
    let sub = index.add_file(&repo, b"sub", &options).await;
    assert_eq!(sub.unwrap_err().kind(), ErrorKind::Unsupported);

    // One that git staged must not pass for unchanged after it moves.
    git.git(&["-c", "advice.addEmbeddedRepo=false", "add", "sub"]);
    git.git(&["-C", "sub", "commit", "-q", "--allow-empty", "-m", "two"]);
    let mut index = read(&repo).await;
    let sub = index.add_file(&repo, b"sub", &options).await;
    assert_eq!(sub.unwrap_err().kind(), ErrorKind::Unsupported);
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn opening_and_locking() {
    let git = Repo::new("repository-open", HashAlgo::Sha1);
    let repo = open(&git).await;
    let index = read(&repo).await;
    assert!(index.is_unborn());
    git.write(".git/index.lock", b"");
    let held = hold_locked_index(&repo).await;
    assert!(held.unwrap_err().is_held());

    let oid = repo.write_object(ObjectType::Blob, b"x").await.unwrap();
    let exists = repo.has_object(&oid).await.unwrap();
    assert!(exists);
    let object = repo.read_object(&oid).await.unwrap();
    assert_eq!(object, Some((ObjectType::Blob, b"x".to_vec())));

    let config = IndexConfig::default();
    for (dir, tree) in [("missing", ""), (".git", "missing")] {
        let (dir, tree) = (git.path(dir), git.path(tree));
        let result = Repository::open(
            &dir,
            &tree,
            HashAlgo::Sha1,
            config,
            FileRefOptions::default(),
        )
        .await;
        assert_eq!(result.err().unwrap().kind(), ErrorKind::NotFound);
    }
}

const WHO: &str = "A <a@example.com> 1700000000 +0000";

/// Commit a tree to the branch that `HEAD` points to.
#[maybe_async::maybe_async]
async fn commit<O: ObjectStore, R: RefStore>(
    repo: &Repository<O, R>,
    tree: &str,
    parent: Option<ObjectId>,
    subject: &str,
) -> Result<ObjectId, RefError> {
    let parents = parent.map_or(String::new(), |parent| format!("parent {parent}\n"));
    let text = format!("tree {tree}\n{parents}author {WHO}\ncommitter {WHO}\n\n{subject}\n");
    let oid = repo.write_object(ObjectType::Commit, text.as_bytes()).await;
    let oid = oid.unwrap();
    let expected = parent.map_or(Expected::Missing, |parent| {
        Expected::Value(RefValue::Id(parent))
    });
    let update = set("HEAD", oid, subject).expecting(expected);
    repo.update_refs(&[update]).await?;
    Ok(oid)
}

fn set(name: &str, oid: ObjectId, message: &str) -> RefUpdate {
    let log = RefLog {
        committer: WHO.into(),
        message: message.into(),
        create: false,
    };
    RefUpdate::new(name, Change::Set(RefValue::Id(oid)), Some(log))
}

/// The whole way from files to a branch without running git.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn commits_match_git() {
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        let git = Repo::new("repository-commit", algo);
        let repo = open(&git).await;
        git.write("a", b"one\n");
        git.write("dir/b", b"two\n");
        let tree = stage(&repo, &["a", "dir/b"]).await;
        let first = commit(&repo, &tree, None, "first").await.unwrap();
        assert_eq!(git.git(&["status", "--porcelain"]), "");
        git.git(&["pack-refs", "--all"]);

        git.write("a", b"changed\n");
        let tree = stage(&repo, &["a"]).await;
        let second = commit(&repo, &tree, Some(first), "second").await.unwrap();
        assert_eq!(git.git(&["status", "--porcelain"]), "");
        let log = git.git(&["log", "--format=%H %s", "main"]);
        assert_eq!(log, format!("{second} second\n{first} first"));
        assert_eq!(git.git(&["reflog", "--format=%gs"]), "second\nfirst");
        git.git(&["fsck", "--strict"]);

        // Someone else committed in between: the branch stays where it is.
        let late = commit(&repo, &tree, Some(first), "late").await;
        assert!(matches!(late, Err(RefError::Changed { .. })));
        let head = resolve_ref(&repo, b"HEAD").await.unwrap();
        assert_eq!(head.name, b"refs/heads/main");
        assert_eq!(head.oid, Some(second));
    }
}

/// The new value of each ref is accepted or refused as by `git update-ref`.
#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn new_values_are_checked() {
    let git = Repo::new("repository-values", HashAlgo::Sha1);
    let repo = open(&git).await;
    let tree = stage(&repo, &[]).await;
    let first = commit(&repo, &tree, None, "first").await.unwrap();
    let blob = repo.write_object(ObjectType::Blob, b"x").await.unwrap();
    let tag = format!("object {first}\ntype commit\ntag v1\ntagger {WHO}\n\nv1\n");
    let tag = repo.write_object(ObjectType::Tag, tag.as_bytes()).await;
    let tag = tag.unwrap();
    let missing = hash_object(HashAlgo::Sha1, ObjectType::Blob, b"missing");
    for (name, oid, accepted) in [
        ("HEAD", first, true),
        ("HEAD", blob, false),
        ("HEAD", missing, false),
        ("refs/heads/new", first, true),
        ("refs/heads/new", tag, false),
        ("refs/heads/new", missing, false),
        ("refs/tags/new", blob, true),
        ("refs/tags/new", tag, true),
        ("refs/tags/new", missing, false),
    ] {
        let theirs = git.try_git(&["update-ref", name, &oid.to_string()], b"");
        assert_eq!(theirs.status.success(), accepted, "{name} {oid}");
        let before = git.git(&["for-each-ref"]);
        // A good update in the same call must not happen either.
        let good = set("refs/heads/other", first, "");
        let ours = repo.update_refs(&[good, set(name, oid, "")]).await;
        match ours {
            Ok(()) => assert!(accepted, "{name} {oid}"),
            Err(RefError::MissingObject { oid: found, .. }) => assert_eq!(found, missing),
            Err(RefError::NotCommit { oid: found, .. }) => assert!(found == blob || found == tag),
            Err(e) => panic!("{e}"),
        }
        if accepted {
            git.git(&["update-ref", "-d", "refs/heads/other"]);
        }
        assert_eq!(git.git(&["for-each-ref"]), before, "{name} {oid}");
    }

    // Git misses that this one leads to a branch.
    git.git(&["symbolic-ref", "refs/x/alias", "refs/heads/new"]);
    let through = repo.update_refs(&[set("refs/x/alias", blob, "")]).await;
    assert!(matches!(through, Err(RefError::NotCommit { .. })));
    let itself = RefUpdate {
        follow: false,
        ..set("refs/x/alias", blob, "")
    };
    repo.update_refs(&[itself]).await.unwrap();

    // What is not an object ID is left to the ref store, which can also be
    // used without any checks.
    for null in [HashAlgo::Sha1.null_oid(), HashAlgo::Sha256.null_oid()] {
        let error = repo.update_refs(&[set("refs/x/y", null, "")]).await;
        assert!(matches!(error, Err(RefError::InvalidUpdate { .. })));
    }
    let unchecked = repo
        .refs()
        .update_refs(&[set("refs/x/y", missing, "")])
        .await;
    unchecked.unwrap();

    // An object that cannot be read is not taken for a missing one.
    let hex = blob.to_string();
    let path = git.path(&format!(".git/objects/{}/{}", &hex[..2], &hex[2..]));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&path, b"damaged").unwrap();
    let damaged = repo.update_refs(&[set("refs/tags/new", blob, "")]).await;
    assert!(
        matches!(damaged, Err(RefError::Object { .. })),
        "{damaged:?}"
    );
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn linked_worktrees_and_reftable_are_refused() {
    let git = Repo::new("repository-layouts", HashAlgo::Sha1);
    git.git(&["commit", "-q", "--allow-empty", "-m", "one"]);
    git.git(&["worktree", "add", "-q", "linked"]);
    git.git(&["init", "-q", "--ref-format=reftable", "tables"]);
    for (dir, tree) in [
        (".git/worktrees/linked", "linked"),
        ("tables/.git", "tables"),
    ] {
        let (dir, tree) = (git.path(dir), git.path(tree));
        let (config, refs) = (IndexConfig::default(), FileRefOptions::default());
        let result = Repository::open(&dir, &tree, HashAlgo::Sha1, config, refs).await;
        assert_eq!(result.err().unwrap().kind(), ErrorKind::Unsupported);
    }
}

/// Stores that have nothing to do with files.
struct MemoryObjects {
    algo: HashAlgo,
    objects: Mutex<BTreeMap<String, (ObjectType, Vec<u8>)>>,
}

struct MemoryRefs {
    algo: HashAlgo,
    refs: Mutex<BTreeMap<Vec<u8>, RefValue>>,
}

#[maybe_async::maybe_async(AFIT)]
impl ObjectStore for MemoryObjects {
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    async fn has_object(&self, oid: &ObjectId) -> io::Result<bool> {
        Ok(self.objects.lock().unwrap().contains_key(&oid.to_string()))
    }

    async fn read_object(&self, oid: &ObjectId) -> io::Result<Option<(ObjectType, Vec<u8>)>> {
        Ok(self.objects.lock().unwrap().get(&oid.to_string()).cloned())
    }

    async fn find_prefix(&self, prefix: &OidPrefix) -> io::Result<Vec<ObjectId>> {
        let objects = self.objects.lock().unwrap();
        let oids = objects
            .iter()
            .map(|(_, (kind, data))| hash_object(self.algo, *kind, data));
        Ok(oids.filter(|oid| prefix.matches(oid)).collect())
    }

    async fn write_object(&self, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        let oid = hash_object(self.algo, kind, data);
        let object = (kind, data.to_vec());
        self.objects.lock().unwrap().insert(oid.to_string(), object);
        Ok(oid)
    }

    fn has_promisor_remote(&self) -> bool {
        true
    }
}

/// Only what the test needs: it follows symbolic refs, but expects nothing.
#[maybe_async::maybe_async(AFIT)]
impl RefStore for MemoryRefs {
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    async fn read_ref(&self, name: &[u8]) -> Result<Option<RefValue>, RefError> {
        Ok(self.refs.lock().unwrap().get(name).cloned())
    }

    async fn list_refs(&self, _prefix: &[u8]) -> Result<RefList, RefError> {
        Ok(RefList::default())
    }

    async fn update_refs(&self, updates: &[RefUpdate]) -> Result<(), RefError> {
        for update in updates {
            let target = resolve_ref(self, &update.name).await?;
            if let Change::Set(value) = &update.change {
                let mut refs = self.refs.lock().unwrap();
                refs.insert(target.name, value.clone());
            }
        }
        Ok(())
    }

    async fn read_reflog(&self, _name: &[u8]) -> Result<Option<Vec<ReflogEntry>>, RefError> {
        Ok(None)
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn other_stores_can_be_used() {
    let git = Repo::new("repository-memory", HashAlgo::Sha256);
    let (dir, worktree) = (git.path(".git"), git.path(""));
    let config = IndexConfig::default();
    let objects = |algo| MemoryObjects {
        algo,
        objects: Mutex::default(),
    };
    let head = RefValue::Symbolic(b"refs/heads/main".to_vec());
    let refs = || MemoryRefs {
        algo: HashAlgo::Sha256,
        refs: Mutex::new([(b"HEAD".to_vec(), head.clone())].into()),
    };
    let mixed = objects(HashAlgo::Sha1);
    let mixed = Repository::with_stores(&dir, &worktree, config, mixed, refs()).await;
    assert_eq!(mixed.err().unwrap().kind(), ErrorKind::InvalidInput);

    let objects = objects(HashAlgo::Sha256);
    let repo = Repository::with_stores(&dir, &worktree, config, objects, refs()).await;
    let repo = repo.unwrap();
    assert!(repo.has_promisor_remote());
    git.write("dir/a", b"one\n");
    let tree = stage(&repo, &["dir/a"]).await;
    let first = commit(&repo, &tree, None, "first").await.unwrap();
    let main = repo.read_ref(b"refs/heads/main").await.unwrap();
    assert_eq!(main, Some(RefValue::Id(first)));
    let missing = git.oid(&"1".repeat(64));
    let error = repo.update_refs(&[set("HEAD", missing, "")]).await;
    assert!(matches!(error, Err(RefError::MissingObject { .. })));

    // Two trees, a blob and a commit, none of them in git's files.
    assert_eq!(repo.objects().objects.lock().unwrap().len(), 4);
    assert_eq!(git.git(&["count-objects"]), "0 objects, 0 kilobytes");
    assert_eq!(git.git(&["for-each-ref"]), "");

    // One of each kind.
    let files = FileStore::open(&dir.join("objects"), HashAlgo::Sha256).await;
    let repo = Repository::with_stores(&dir, &worktree, config, files.unwrap(), refs()).await;
    let blob = repo.unwrap().write_object(ObjectType::Blob, b"x").await;
    assert_eq!(
        git.git(&["cat-file", "-p", &blob.unwrap().to_string()]),
        "x"
    );
}
