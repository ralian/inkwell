"""Tests of ``inkwell.refs``, with the installed git as the reference.

``rust/inkwell/tests/refs.rs`` tests the store itself in more depth. These
tests are about what crosses into Python.
"""

import os
import threading

import pytest
from conftest import git

from inkwell.odb import FileObjectStore, HashAlgo, ObjectId, ObjectType
from inkwell.refs import (
    BrokenRefError,
    Change,
    Expected,
    FileRefStore,
    InvalidRefError,
    LogRefs,
    Ref,
    RefChangedError,
    RefConflictError,
    RefError,
    RefList,
    RefLockedError,
    RefLog,
    RefStore,
    RefUpdate,
    ResolvedRef,
)

WHO = "A <a@example.com>"
LOG = RefLog(f"{WHO} 1700000000 -0130", "because\nof this")


@pytest.fixture
def ids(repo, algo):
    """Three commits that no ref points to."""
    store = FileObjectStore(repo / ".git" / "objects", algo)
    tree = store.write_object(ObjectType.TREE, b"")
    who = f"{WHO} 1700000000 +0000"
    texts = [f"tree {tree}\nauthor {who}\ncommitter {who}\n\n{n}\n" for n in range(3)]
    return [store.write_object(ObjectType.COMMIT, text.encode()) for text in texts]


@pytest.fixture
def store(repo, algo):
    return FileRefStore(repo / ".git", algo)


def rev_parse(repo, name):
    return git(repo, "rev-parse", name).decode().strip()


def test_update_through_head(repo, store, ids, algo):
    assert store.read_ref("HEAD") == "refs/heads/main"
    assert store.read_ref("refs/heads/main") is None
    assert store.resolve_ref("HEAD") == ResolvedRef("refs/heads/main", None)

    store.update_refs([RefUpdate("HEAD", ids[0], Expected.MISSING, log=LOG)])
    store.update_refs([RefUpdate("HEAD", ids[1], ids[0], log=LOG)])
    assert rev_parse(repo, "main") == str(ids[1])
    assert store.read_ref("refs/heads/main") == ids[1]
    assert store.resolve_ref("HEAD") == ResolvedRef("refs/heads/main", ids[1])
    for name in ("HEAD", "refs/heads/main"):
        entries = store.read_reflog(name)
        assert [entry.new for entry in entries] == ids[:2]
        assert entries[0].old == ObjectId(algo, bytes(algo.raw_size))
        assert (entries[1].committer, entries[1].message) == (WHO, "because of this")
        assert (entries[1].time, entries[1].time_zone) == (1700000000, -130)
    reflog = git(repo, "reflog", "--format=%gs").decode().splitlines()
    assert reflog == ["because of this"] * 2
    assert store.read_reflog("refs/heads/none") is None


def test_symbolic_refs(repo, store, ids):
    store.update_refs([RefUpdate("refs/heads/a", ids[0])])
    move = RefUpdate("HEAD", "refs/heads/a", expected="refs/heads/main", follow=False)
    store.update_refs([move])
    assert git(repo, "symbolic-ref", "HEAD") == b"refs/heads/a\n"
    with pytest.raises(RefChangedError, match="refs/heads/a but expected"):
        store.update_refs([move])
    store.update_refs([RefUpdate("HEAD", ids[1], follow=False)])
    assert rev_parse(repo, "HEAD") == str(ids[1])
    assert rev_parse(repo, "refs/heads/a") == str(ids[0])


def test_list_refs(repo, store, ids):
    names = ["refs/heads/a", "refs/heads/b", "refs/tags/v1"]
    store.update_refs(RefUpdate(name, ids[0]) for name in names)
    git(repo, "tag", "-a", "-m", "tag", "v2", str(ids[1]))
    git(repo, "pack-refs", "--all")
    store.update_refs([RefUpdate("refs/heads/b", ids[2])])
    store.update_refs([RefUpdate("refs/x/HEAD", "refs/heads/a", follow=False)])

    listed = store.list_refs()
    shown = git(repo, "for-each-ref", "--format=%(refname)").decode().splitlines()
    assert [ref.name for ref in listed.refs] == shown
    assert listed.problems == []
    assert store.list_refs("refs/heads/") == RefList(
        [Ref("refs/heads/a", ids[0]), Ref("refs/heads/b", ids[2])], []
    )
    assert store.list_refs("refs/x").refs == [Ref("refs/x/HEAD", "refs/heads/a")]
    tag = store.list_refs("refs/tags/v2").refs[0]
    assert (str(tag.value), tag.peeled) == (rev_parse(repo, "v2"), ids[1])


def test_delete_and_verify(repo, store, ids):
    store.update_refs([RefUpdate("refs/heads/a", ids[0])])
    git(repo, "pack-refs", "--all")
    verify = RefUpdate("refs/heads/a", Change.VERIFY, ids[0])
    store.update_refs([verify, RefUpdate("refs/heads/b", ids[1])])
    with pytest.raises(RefChangedError):
        store.update_refs([RefUpdate("refs/heads/a", Change.DELETE, ids[1])])
    store.update_refs([RefUpdate("refs/heads/a", Change.DELETE, ids[0])])
    assert store.read_ref("refs/heads/a") is None
    assert git(repo, "for-each-ref", "--format=%(refname)") == b"refs/heads/b\n"


def test_errors(repo, store, ids, algo):
    store.update_refs([RefUpdate("refs/heads/a", ids[0])])
    (repo / ".git/refs/heads/broken").write_text("nonsense\n")
    (repo / ".git/refs/heads/held.lock").touch()
    null = ObjectId(algo, bytes(algo.raw_size))
    other = next(a for a in (HashAlgo.SHA1, HashAlgo.SHA256) if a != algo)
    other = ObjectId(other, b"1" * other.raw_size)
    for update, error in [
        (RefUpdate("refs/heads/a", ids[1], Expected.MISSING), RefChangedError),
        (RefUpdate("refs/heads/new", ids[1], ids[0]), RefChangedError),
        (RefUpdate("refs/heads/a/b", ids[1]), RefConflictError),
        (RefUpdate("refs/heads/held", ids[1]), RefLockedError),
        (RefUpdate("refs/heads/broken", ids[1]), BrokenRefError),
        (RefUpdate("refs/heads/good", ids[1]), InvalidRefError),
        (RefUpdate("refs/heads/..", ids[1]), InvalidRefError),
        (RefUpdate("refs/heads/x", null), InvalidRefError),
        (RefUpdate("refs/heads/x", other), InvalidRefError),
        # A hex ID as a string would be the target of a symbolic ref.
        (RefUpdate("refs/heads/x", str(ids[1]), follow=False), InvalidRefError),
    ]:
        assert issubclass(error, RefError)
        with pytest.raises(error, match="refs/heads|invalid ref name"):
            store.update_refs([RefUpdate("refs/heads/good", ids[1]), update])
        assert store.read_ref("refs/heads/good") is None

    listed = store.list_refs()
    assert [ref.name for ref in listed.refs] == ["refs/heads/a"]
    assert [type(problem) for problem in listed.problems] == [BrokenRefError]
    with pytest.raises(InvalidRefError):
        store.read_ref("main")
    loop = [("refs/x/a", "refs/x/b"), ("refs/x/b", "refs/x/a")]
    store.update_refs(RefUpdate(*pair, follow=False) for pair in loop)
    with pytest.raises(BrokenRefError, match="too many"):
        store.resolve_ref("refs/x/a")


@pytest.mark.parametrize(
    "update",
    [
        RefUpdate("refs/heads/a", None),  # ty: ignore[invalid-argument-type]
        RefUpdate(b"refs/heads/a", "refs/heads/b"),  # ty: ignore[invalid-argument-type]
        RefUpdate("refs/heads/a", Expected.ANY),  # ty: ignore[invalid-argument-type]
        RefUpdate("refs/heads/a", Change.DELETE, None),  # ty: ignore[invalid-argument-type]
        "refs/heads/a",
    ],
    ids=["no value", "bytes", "wrong enum", "expected None", "no update"],
)
def test_other_types_are_refused(store, update):
    with pytest.raises((TypeError, AttributeError)):
        store.update_refs([update])


def test_file_system_errors(repo, store, ids):
    (repo / ".git/packed-refs").mkdir()
    with pytest.raises(OSError, match="packed-refs"):
        store.read_ref("refs/heads/a")


def test_names_that_are_not_utf8(repo, store, ids):
    raw = b"refs/heads/caf\xe9"
    name = raw.decode("utf-8", "surrogateescape")
    if os.name == "nt":
        # Windows file names are Unicode, so a raw byte cannot be stored.
        name = "refs/heads/caf\u00e9"
        raw = name.encode()
    log = RefLog(f"\udce9 {LOG.committer}", "gr\udcfc\u00df")
    store.update_refs([RefUpdate(name, ids[0], log=log)])
    assert git(repo, "for-each-ref", "--format=%(refname)") == raw + b"\n"
    assert store.list_refs().refs == [Ref(name, ids[0])]
    [entry] = store.read_reflog(name)
    assert (entry.committer, entry.message) == (f"\udce9 {WHO}", log.message)


@pytest.mark.parametrize(
    ("log_refs", "logged"),
    [
        (LogRefs.NONE, []),
        (LogRefs.NORMAL, ["refs/heads/a"]),
        (LogRefs.ALWAYS, ["refs/heads/a", "refs/tags/a"]),
    ],
    ids=["none", "normal", "always"],
)
def test_log_refs(repo, algo, ids, log_refs, logged):
    store = FileRefStore(str(repo / ".git"), algo, log_refs=log_refs)
    names = ["refs/heads/a", "refs/tags/a"]
    store.update_refs(RefUpdate(name, ids[0], log=LOG) for name in names)
    assert [name for name in names if store.read_reflog(name) is not None] == logged


def test_threads_do_not_lose_updates(store, ids):
    name = "refs/heads/main"
    store.update_refs([RefUpdate(name, ids[0], log=LOG)])

    def move():
        moved = 0
        while moved < 20:
            old = store.read_ref(name)
            new = ids[(ids.index(old) + 1) % len(ids)]
            try:
                store.update_refs([RefUpdate(name, new, old, log=LOG)])
            except (RefChangedError, RefLockedError):
                continue
            moved += 1

    threads = [threading.Thread(target=move) for _ in range(4)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    entries = store.read_reflog(name)
    assert len(entries) == 81
    assert all(a.new == b.old for a, b in zip(entries, entries[1:]))


def test_open_refuses_what_is_not_supported(tmp_path):
    with pytest.raises(FileNotFoundError):
        FileRefStore(tmp_path / "missing", HashAlgo.SHA1)
    git(tmp_path, "init", "-q", "tables")
    (tmp_path / "tables/.git/reftable").mkdir()
    with pytest.raises(OSError, match="reftable"):
        FileRefStore(tmp_path / "tables/.git", HashAlgo.SHA1)


def test_ref_store_subclass(algo, ids):
    class MemoryRefs(RefStore):
        hash_algo = algo

        def read_ref(self, name):
            return {"HEAD": "refs/heads/main", "refs/heads/main": ids[0]}.get(name)

        def list_refs(self, prefix=""):
            raise NotImplementedError

        def update_refs(self, updates):
            raise NotImplementedError

        def read_reflog(self, name):
            return None

    assert MemoryRefs().resolve_ref("HEAD") == ResolvedRef("refs/heads/main", ids[0])
    with pytest.raises(TypeError):
        RefStore()  # ty: ignore[abstract-class-instantiation]
