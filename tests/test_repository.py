"""Tests of ``inkwell.repository``, with the installed git as the reference."""

import pytest
from conftest import git

from inkwell.odb import HashAlgo, ObjectId, ObjectStore, ObjectType, hash_object
from inkwell.refs import (
    Change,
    Expected,
    InvalidRefError,
    LogRefs,
    RefChangedError,
    RefLog,
    RefStore,
    RefUpdate,
    ResolvedRef,
)
from inkwell.repository import Repository

WHO = "A <a@example.com> 1700000000 +0000"


@pytest.fixture
def repository(repo, algo):
    return Repository(repo / ".git", repo, algo)


def commit(repository, files, parent, subject):
    """Commit ``files``, a dict of contents by name, to the current branch."""
    write = repository.write_object
    blobs = {name: write(ObjectType.BLOB, data) for name, data in files.items()}
    entries = [
        f"100644 {name}\0".encode() + bytes(blobs[name]) for name in sorted(blobs)
    ]
    lines = [
        f"tree {write(ObjectType.TREE, b''.join(entries))}",
        *([f"parent {parent}"] if parent else []),
        f"author {WHO}",
        f"committer {WHO}",
        "",
        f"{subject}\n",
    ]
    oid = write(ObjectType.COMMIT, "\n".join(lines).encode())
    log = RefLog(WHO, f"commit: {subject}")
    expected = parent or Expected.MISSING
    repository.update_refs([RefUpdate("HEAD", oid, expected, log=log)])
    return oid


def test_commits_match_git(repo, repository, algo):
    first = commit(repository, {"a": b"one\n", "b": b"two\n"}, None, "first")
    git(repo, "pack-refs", "--all")
    git(repo, "repack", "-adq")
    second = commit(repository, {"a": b"changed\n"}, first, "second")

    log = git(repo, "log", "--format=%H %s", "main").decode().splitlines()
    assert log == [f"{second} second", f"{first} first"]
    reflog = git(repo, "reflog", "--format=%gs").decode().splitlines()
    assert reflog == ["commit: second", "commit: first"]
    assert git(repo, "show", "HEAD:a") == b"changed\n"
    git(repo, "fsck", "--strict")

    with pytest.raises(RefChangedError):
        commit(repository, {"a": b"late\n"}, first, "late")
    assert repository.resolve_ref("HEAD") == ResolvedRef("refs/heads/main", second)
    assert [entry.new for entry in repository.read_reflog("HEAD")] == [first, second]


def test_new_values_are_checked(repo, repository, algo):
    first = commit(repository, {}, None, "first")
    blob = repository.write_object(ObjectType.BLOB, b"x")
    missing = hash_object(algo, ObjectType.BLOB, b"missing")
    for name, oid, accepted in [
        ("HEAD", blob, False),
        ("HEAD", missing, False),
        ("refs/heads/new", blob, False),
        ("refs/heads/new", first, True),
        ("refs/tags/new", missing, False),
        ("refs/tags/new", blob, True),
    ]:
        theirs = git(repo, "update-ref", name, str(oid), check=False)
        assert (theirs.returncode == 0) == accepted
        if accepted:
            repository.update_refs([RefUpdate(name, oid)])
            continue
        before = git(repo, "for-each-ref")
        with pytest.raises(InvalidRefError, match=str(oid)):
            good = RefUpdate("refs/heads/good", first)
            repository.update_refs([good, RefUpdate(name, oid)])
        assert git(repo, "for-each-ref") == before


def test_damaged_objects_are_not_missing(repo, repository):
    blob = repository.write_object(ObjectType.BLOB, b"x")
    path = repo / ".git/objects" / str(blob)[:2] / str(blob)[2:]
    path.chmod(0o644)
    path.write_bytes(b"damaged")
    with pytest.raises(OSError, match="refs/tags/x"):
        repository.update_refs([RefUpdate("refs/tags/x", blob)])


def test_is_both_stores(repo, repository, algo):
    assert isinstance(repository, ObjectStore)
    assert isinstance(repository, RefStore)
    assert repository.hash_algo == algo
    assert repository.git_dir == (repo / ".git").resolve()
    assert repository.worktree == repo.resolve()

    oid = repository.write_object(ObjectType.BLOB, b"x")
    assert repository.has_object(oid)
    assert repository.read_object(oid) == (ObjectType.BLOB, b"x")
    assert repository.read_object(ObjectId(algo, b"1" * algo.raw_size)) is None
    repository.update_refs([RefUpdate("refs/tags/x", oid)])
    assert repository.read_ref("refs/tags/x") == oid
    assert [ref.name for ref in repository.list_refs("refs/t").refs] == ["refs/tags/x"]
    repository.update_refs([RefUpdate("refs/tags/x", Change.DELETE)])
    assert repository.list_refs().refs == []


def test_log_refs(repo, algo):
    repository = Repository(str(repo / ".git"), str(repo), algo, log_refs=LogRefs.NONE)
    commit(repository, {}, None, "first")
    assert repository.read_reflog("HEAD") is None


def test_open_refuses_what_is_not_supported(tmp_path):
    git(tmp_path, "init", "-q", "main")
    main = tmp_path / "main"
    with pytest.raises(FileNotFoundError):
        Repository(main / ".git", tmp_path / "missing", HashAlgo.SHA1)
    git(main, "commit", "-q", "--allow-empty", "-m", "one")
    git(main, "worktree", "add", "-q", "../linked")
    with pytest.raises(OSError, match="linked work trees"):
        Repository(main / ".git/worktrees/linked", tmp_path / "linked", HashAlgo.SHA1)
