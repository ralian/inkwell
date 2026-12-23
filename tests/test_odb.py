"""Tests of ``inkwell.odb``, with hashlib and the installed git as references."""

import hashlib
import subprocess

import pytest
from conftest import git

from inkwell.odb import (
    FileObjectStore,
    HashAlgo,
    ObjectId,
    ObjectStore,
    ObjectType,
    hash_object,
)

ALGOS = [HashAlgo.SHA1, HashAlgo.SHA256]
KINDS = [ObjectType.COMMIT, ObjectType.TREE, ObjectType.BLOB, ObjectType.TAG]


class MemoryStore(ObjectStore):
    def __init__(self, algo):
        self.algo = algo
        self.objects = {}

    @property
    def hash_algo(self):
        return self.algo

    def has_object(self, oid):
        return oid in self.objects

    def read_object(self, oid):
        return self.objects.get(oid)

    def find_prefix(self, prefix):
        return sorted(
            (oid for oid in self.objects if str(oid).startswith(prefix)), key=bytes
        )

    def write_object(self, kind, data):
        oid = hash_object(self.algo, kind, data)
        self.objects[oid] = (kind, data)
        return oid


def test_hash_algo():
    sizes = [(a.name, a.raw_size, a.hex_size) for a in ALGOS]
    assert sizes == [("sha1", 20, 40), ("sha256", 32, 64)]
    assert len(set(ALGOS)) == 2


def test_object_type():
    assert [kind.name for kind in KINDS] == ["commit", "tree", "blob", "tag"]
    assert len(set(KINDS)) == 4
    assert ObjectType.BLOB != ObjectType.TREE


def test_object_id_round_trip(algo):
    raw = bytes(range(algo.raw_size))
    oid = ObjectId(algo, raw)
    assert bytes(oid) == raw
    assert str(oid) == raw.hex()
    assert oid.algo == algo
    assert raw.hex() in repr(oid)
    parsed = ObjectId.from_hex(algo, raw.hex().upper())
    assert parsed == oid
    assert hash(parsed) == hash(oid)


def test_null_object_id(algo):
    assert ObjectId(algo, bytes(algo.raw_size)).is_null
    assert not ObjectId.from_hex(algo, "1" * algo.hex_size).is_null


def test_null_object_ids_differ_by_algorithm():
    assert len({ObjectId(algo, bytes(algo.raw_size)) for algo in ALGOS}) == 2


@pytest.mark.parametrize("size", [0, 19, 21, 32])
def test_object_id_rejects_wrong_size(size):
    with pytest.raises(ValueError, match=f"has 20 bytes, not {size}"):
        ObjectId(HashAlgo.SHA1, bytes(size))


@pytest.mark.parametrize("text", ["", "1" * 39, "1" * 41, "g" * 40, "é" * 20])
def test_object_id_rejects_bad_hex(text):
    with pytest.raises(ValueError, match="not a sha1 object ID"):
        ObjectId.from_hex(HashAlgo.SHA1, text)


def test_object_id_is_immutable():
    with pytest.raises(AttributeError):
        ObjectId(HashAlgo.SHA1, bytes(20)).algo = HashAlgo.SHA256  # ty: ignore[invalid-assignment]


@pytest.mark.parametrize("data", [b"", b"a\0b", b"x" * 100_000], ids=len)
@pytest.mark.parametrize("kind", KINDS, ids=lambda kind: kind.name)
def test_hash_object_matches_hashlib(algo, kind, data):
    header = f"{kind.name} {len(data)}\0".encode()
    expected = hashlib.new(algo.name, header + data).hexdigest()
    assert str(hash_object(algo, kind, data)) == expected


def test_hash_object_matches_git(algo, tmp_path):
    data = b"hello\r\n\0world"
    init = ["git", "init", "-q", f"--object-format={algo.name}", str(tmp_path)]
    subprocess.run(init, check=True)
    command = ["git", "-C", str(tmp_path), "hash-object", "--stdin"]
    git = subprocess.run(command, input=data, capture_output=True, check=True)
    assert git.stdout.decode().strip() == str(hash_object(algo, ObjectType.BLOB, data))


@pytest.mark.parametrize(
    "args",
    [(HashAlgo.SHA1, ObjectType.BLOB, "text"), ("sha1", ObjectType.BLOB, b"")],
    ids=["str data", "str algo"],
)
def test_hash_object_rejects_other_types(args):
    with pytest.raises(TypeError):
        hash_object(*args)


def test_object_store_subclass(algo):
    store = MemoryStore(algo)
    oid = store.write_object(ObjectType.BLOB, b"data")
    missing = ObjectId(algo, bytes(algo.raw_size))
    assert store.has_object(oid)
    assert not store.has_object(missing)
    assert store.read_object(oid) == (ObjectType.BLOB, b"data")
    assert store.read_object(missing) is None
    assert not store.has_promisor_remote()
    assert not store.is_replaced(oid)


@pytest.fixture
def store(repo, algo):
    return FileObjectStore(repo / ".git" / "objects", algo)


@pytest.mark.parametrize("data", [b"", b"a\0b", bytes(range(256)) * 999], ids=len)
def test_file_store_writes_what_git_reads(repo, store, data):
    oid = store.write_object(ObjectType.BLOB, data)
    assert git(repo, "cat-file", "blob", str(oid)) == data
    assert store.has_object(oid)
    assert store.read_object(oid) == (ObjectType.BLOB, data)
    assert store.write_object(ObjectType.BLOB, data) == oid
    git(repo, "fsck", "--strict")


def test_file_store_reads_what_git_packs(repo, store, algo):
    lines = [b"line %d\n" % n for n in range(2000)]
    blobs = [b"".join(lines[n:]) for n in range(20)]
    write = ["hash-object", "-w", "--stdin"]
    oids = [git(repo, *write, stdin=blob).decode().strip() for blob in blobs]
    names = "".join(f"{oid}\n" for oid in oids).encode()
    git(repo, "pack-objects", "-q", ".git/objects/pack/pack", stdin=names)
    git(repo, "prune-packed")
    assert git(repo, "count-objects").startswith(b"0 objects")
    for oid, blob in zip(oids, blobs):
        parsed = ObjectId.from_hex(algo, oid)
        assert store.has_object(parsed)
        assert store.read_object(parsed) == (ObjectType.BLOB, blob)


def test_file_store_missing_object(store, algo):
    missing = ObjectId.from_hex(algo, "1" * algo.hex_size)
    assert not store.has_object(missing)
    assert store.read_object(missing) is None


def test_file_store_damaged_object(store):
    oid = store.write_object(ObjectType.BLOB, b"data")
    path = store.objects_dir / str(oid)[:2] / str(oid)[2:]
    path.chmod(0o644)
    path.write_bytes(path.read_bytes()[:-1])
    with pytest.raises(OSError, match="corrupt"):
        store.read_object(oid)


def test_file_store_rejects_other_algorithm(store, algo):
    other = next(a for a in ALGOS if a != algo)
    oid = ObjectId(other, bytes(other.raw_size))
    for method in (store.has_object, store.read_object):
        with pytest.raises(ValueError, match=f"a {other.name} object ID"):
            method(oid)


def test_file_store_needs_a_directory(tmp_path):
    with pytest.raises(FileNotFoundError):
        FileObjectStore(tmp_path / "missing", HashAlgo.SHA1)
    file = tmp_path / "file"
    file.touch()
    with pytest.raises(NotADirectoryError):
        FileObjectStore(str(file), HashAlgo.SHA1)


def test_object_store_is_abstract():
    with pytest.raises(TypeError):
        ObjectStore()  # ty: ignore[abstract-class-instantiation]
