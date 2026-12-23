"""Tests of the names of objects, with the installed git as the reference."""

import os

import pytest
from conftest import git

from inkwell.object_name import (
    AmbiguousNameError,
    Expect,
    NameOptions,
    NoTrackingError,
    ObjectNameError,
    PathNotFoundError,
    RefMatch,
    SymlinkError,
    approxidate,
    tag_ref,
)
from inkwell.odb import HashAlgo, ObjectId, ObjectType, hash_object
from inkwell.refs import InvalidRefError
from inkwell.repository import Repository

START = 1_700_000_000


def commit(repo, n, **files):
    for name, text in files.items():
        (repo / name).write_text(text)
    git(repo, "add", "-A")
    date = f"{START + n * 3600} +0000"
    os.environ["GIT_COMMITTER_DATE"] = os.environ["GIT_AUTHOR_DATE"] = date
    git(repo, "commit", "-q", "--allow-empty", "-m", f"commit {n}")


@pytest.fixture
def history(repo, monkeypatch):
    """A repository with two branches, a tag and an upstream branch."""
    monkeypatch.setenv("GIT_COMMITTER_DATE", "")
    monkeypatch.setenv("GIT_AUTHOR_DATE", "")
    (repo / "dir").mkdir()
    (repo / "dir" / "b").write_text("b\n")
    (repo / "link").symlink_to("dir/b")
    (repo / "out").symlink_to("../elsewhere")
    commit(repo, 0, a="zero\n")
    git(repo, "branch", "side")
    commit(repo, 1, a="one\n")
    git(repo, "tag", "-a", "v1", "-m", "one")
    git(repo, "checkout", "-q", "side")
    commit(repo, 2, c="two\n")
    git(repo, "checkout", "-q", "main")
    git(repo, "remote", "add", "origin", "https://example.com/x")
    git(repo, "update-ref", "refs/remotes/origin/main", "HEAD~1")
    git(repo, "config", "branch.main.remote", "origin")
    git(repo, "config", "branch.main.merge", "refs/heads/main")
    return repo


@pytest.fixture
def named(history, algo):
    return Repository(history / ".git", history, algo, config=config(history))


def config(repo):
    entries = git(repo, "config", "--list", "-z").decode().split("\0")[:-1]
    pairs = [entry.partition("\n") for entry in entries]
    return [(key, value if newline else None) for key, newline, value in pairs]


def rev_parse(repo, *args):
    return git(repo, "rev-parse", *args).decode().strip()


NAMES = [
    "HEAD",
    "@",
    "main",
    "side",
    "v1",
    "v1^{}",
    "v1^{tree}",
    "HEAD~1",
    "HEAD^",
    "HEAD^{/commit}",
    ":/commit 2",
    "HEAD:",
    "HEAD:a",
    "HEAD:dir",
    "HEAD:dir/b",
    ":a",
    ":0:dir/b",
    "@{-1}",
    "@{u}",
    "@{upstream}",
    "@{push}",
    "main@{1}",
    "HEAD@{0}",
    "refs/heads/side",
    "heads/side",
    "origin/main",
]


@pytest.mark.parametrize("name", NAMES)
def test_names_match_git(history, named, name):
    assert str(named.resolve_name(name).oid) == rev_parse(history, name)


def test_paths_and_modes(history, named):
    found = named.resolve_name("HEAD:dir/b")
    assert (found.mode, found.path, found.warnings) == (0o100644, "dir/b", [])
    assert named.resolve_name("HEAD").path is None
    in_dir = NameOptions(prefix="dir")
    assert named.resolve_name("HEAD:./b", in_dir) == found
    with pytest.raises(PathNotFoundError, match="exists on disk, but not in") as info:
        (history / "new").touch()
        named.resolve_name("HEAD:new")
    assert info.value.suggestion is None
    with pytest.raises(PathNotFoundError) as info:
        named.resolve_name("HEAD:b", in_dir)
    assert info.value.suggestion == "HEAD:dir/b"
    with pytest.raises(ObjectNameError):
        named.resolve_name("HEAD", NameOptions(require_path=True))


def test_symlinks(history, named):
    follow = NameOptions(follow_symlinks=True)
    target = named.resolve_name("HEAD:dir/b").oid
    assert named.resolve_name("HEAD:link", follow).oid == target
    assert named.resolve_name("HEAD:link").mode == 0o120000
    with pytest.raises(SymlinkError) as info:
        named.resolve_name("HEAD:out", follow)
    assert info.value.target == "../elsewhere"


def test_short_ids(history, named, algo):
    head = named.resolve_name("HEAD").oid
    short = named.abbreviate(head)
    assert short == rev_parse(history, "--short", "HEAD")
    assert named.resolve_name(short).oid == head
    assert named.abbreviate(head, 0) == str(head)
    assert named.find_prefix(short.upper()) == [head]
    assert named.object_type(head) == ObjectType.COMMIT
    assert named.object_type(ObjectId(algo, bytes(algo.raw_size))) is None

    texts = (b"%d" % n for n in range(1_000_000))
    alike = (
        t for t in texts if str(hash_object(algo, ObjectType.BLOB, t))[:4] == short[:4]
    )
    blob = named.write_object(ObjectType.BLOB, next(alike))
    with pytest.raises(AmbiguousNameError, match="ambiguous") as info:
        named.resolve_name(short[:4])
    found = {c.oid: c.kind for c in info.value.candidates}
    assert found == {head: ObjectType.COMMIT, blob: ObjectType.BLOB}
    assert any("commit 1" in c.description for c in info.value.candidates)
    for expect, oid in [(Expect.COMMITTISH, head), (Expect.BLOB, blob)]:
        assert named.resolve_name(short[:4], NameOptions(expect=expect)).oid == oid
    for bad in ["xyz", "0" * (algo.hex_size + 1)]:
        with pytest.raises(ValueError, match="not the start"):
            named.find_prefix(bad)


def test_dates_in_reflogs(named):
    old, new = named.resolve_name("HEAD~1").oid, named.resolve_name("HEAD").oid
    now = NameOptions(now=START + 3600 + 60)
    assert named.resolve_name("main@{30 seconds ago}", now).oid == new
    assert named.resolve_name("main@{30 minutes ago}", now).oid == old
    found = named.resolve_name("main@{2 days ago}", now)
    assert found.oid == old
    assert "only goes back to" in found.warnings[0]
    strict = NameOptions(now=now.now, within_reflog=True)
    with pytest.raises(ObjectNameError):
        named.resolve_name("main@{2 days ago}", strict)


def test_merge_bases(history, named):
    main, side = (named.resolve_name(name).oid for name in ("main", "side"))
    bases = named.merge_bases(main, side)
    assert [str(oid) for oid in bases] == [rev_parse(history, "main~1")]
    assert named.resolve_merge_base("...side") == bases[0]
    assert named.resolve_merge_base("side") == side


def test_peel(history, named):
    tag = named.resolve_name("v1").oid
    assert str(named.peel(tag)) == rev_parse(history, "v1^{}")
    assert str(named.peel(tag, ObjectType.TREE)) == rev_parse(history, "v1^{tree}")
    with pytest.raises(ObjectNameError):
        named.peel(tag, ObjectType.BLOB)


def test_refs(history, named):
    head = named.resolve_name("HEAD").oid
    git(history, "tag", "main", "HEAD~1")
    tag, branch = named.dwim_ref("main")
    assert branch == RefMatch("refs/heads/main", "refs/heads/main", head)
    assert tag.name == "refs/tags/main"
    assert named.resolve_name("main").warnings == ["refname 'main' is ambiguous."]
    assert [found.name for found in named.dwim_log("main")] == ["refs/heads/main"]
    assert named.dwim_ref("HEAD") == [RefMatch("HEAD", "refs/heads/main", head)]
    assert named.shorten_ref("refs/heads/main") == "heads/main"
    assert named.shorten_ref("refs/tags/main") == "main"
    assert named.shorten_ref("refs/tags/main", strict=True) == "tags/main"


def test_branches(history, named, algo):
    assert named.upstream() == named.push_target("main") == "refs/remotes/origin/main"
    assert named.interpret_branch_name("@{-1}~2") == ("side", "~2")
    assert named.interpret_branch_name("main@{u}") == ("origin/main", "")
    assert named.interpret_branch_name("main") is None
    assert named.branch_ref("@{-1}") == "refs/heads/side"
    assert tag_ref("v2") == "refs/tags/v2"
    for make in (named.branch_ref, tag_ref):
        with pytest.raises(InvalidRefError):
            make("a..b")
    with pytest.raises(NoTrackingError, match="no upstream configured"):
        named.upstream("side")
    with pytest.raises(NoTrackingError):
        Repository(history / ".git", history, algo).upstream("main")


def test_errors_and_settings(history, named, algo):
    with pytest.raises(ObjectNameError, match="missing"):
        named.resolve_name("missing")
    other = HashAlgo.SHA1 if algo == HashAlgo.SHA256 else HashAlgo.SHA256
    foreign = ObjectId(other, bytes(other.raw_size))
    for call in (named.abbreviate, named.peel, named.object_type):
        with pytest.raises(ValueError, match="object ID in a"):
            call(foreign)
    short = Repository(history / ".git", history, algo, config=[("core.abbrev", "12")])
    assert len(short.abbreviate(named.resolve_name("HEAD").oid)) == 12
    with pytest.raises(ValueError, match=r"core\.abbrev"):
        Repository(history / ".git", history, algo, config=[("core.abbrev", "x")])


def test_approxidate():
    assert approxidate("2008-02-14 20:30:45 +0000") == 1203021045
    assert approxidate("3.days.ago", START) == START - 3 * 86400
    assert approxidate("nonsense", START) is None
