"""Git objects, their IDs, and object stores.

The types, :func:`hash_object` and the store behind :class:`FileObjectStore`
are implemented in Rust, in ``rust/inkwell/src/odb/`` and ``hash.rs``.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from os import PathLike
from pathlib import Path

from inkwell._native import (
    FileStore,
    HashAlgo,
    ObjectId,
    ObjectType,
    Repository,
    hash_object,
)

__all__ = [
    "FileObjectStore",
    "HashAlgo",
    "ObjectId",
    "ObjectStore",
    "ObjectType",
    "hash_object",
]


class ObjectStore(ABC):
    """What the index needs from a git object database.

    This is the Python form of the Rust trait ``inkwell::odb::ObjectStore``.
    Subclasses implement the abstract methods; the others have defaults for
    a complete repository without replaced objects. Methods raise
    :class:`OSError` if the store fails.
    """

    @property
    @abstractmethod
    def hash_algo(self) -> HashAlgo:
        """The repository's hash algorithm."""

    @abstractmethod
    def has_object(self, oid: ObjectId) -> bool:
        """Check whether an object is stored.

        This looks again for new packs, and fetches from a promisor remote
        if there is one.

        Args:
            oid: The object's ID.

        Returns:
            Whether the object is available.
        """

    @abstractmethod
    def read_object(self, oid: ObjectId) -> tuple[ObjectType, bytes] | None:
        """Read an object.

        Args:
            oid: The object's ID.

        Returns:
            The object's type and contents, or ``None`` if it is not stored.
        """

    @abstractmethod
    def write_object(self, kind: ObjectType, data: bytes) -> ObjectId:
        """Store an object.

        Args:
            kind: The object's type.
            data: The object's contents, without the header.

        Returns:
            The object's ID.
        """

    def has_promisor_remote(self) -> bool:
        """Check whether objects may be missing because of a partial clone.

        Returns:
            ``False`` unless overridden.
        """
        return False

    def is_replaced(self, oid: ObjectId) -> bool:
        """Check whether ``refs/replace/`` maps an object to another one.

        Args:
            oid: The object's ID.

        Returns:
            ``False`` unless overridden.
        """
        return False


class _NativeObjectStore(ObjectStore):
    """The methods of object stores that are implemented in Rust."""

    _objects: FileStore | Repository

    @property
    def hash_algo(self) -> HashAlgo:
        """The hash algorithm the store was opened with."""
        return self._objects.hash_algo

    def has_object(self, oid: ObjectId) -> bool:
        """Check whether an object is stored, without reading it.

        Args:
            oid: The object's ID.

        Returns:
            Whether the object is in the directory or an alternate.
        """
        return self._objects.has_object(oid)

    def read_object(self, oid: ObjectId) -> tuple[ObjectType, bytes] | None:
        """Read an object. Its contents are not checked against its ID.

        Args:
            oid: The object's ID.

        Returns:
            The object's type and contents, or ``None`` if it is not stored.
        """
        return self._objects.read_object(oid)

    def write_object(self, kind: ObjectType, data: bytes) -> ObjectId:
        """Store an object as a loose file, unless it is already stored.

        Args:
            kind: The object's type.
            data: The object's contents, without the header. They are not
                checked to be valid for the type.

        Returns:
            The object's ID.
        """
        return self._objects.write_object(kind, data)


class FileObjectStore(_NativeObjectStore):
    """The objects in a git ``objects`` directory and its alternates.

    Reads packs and loose objects, and writes loose objects.

    Methods raise :class:`ValueError` for an ID of another hash algorithm, and
    :class:`OSError` if the only copy of an object is damaged.

    Behavior to know about:

    - If an object is not found and a pack or alternate could not be searched,
      methods raise an :class:`OSError` that names it. Git prints a message
      and treats the object as missing.
    - The repository's configuration is not read. Loose objects get the
      permissions the umask gives, compression level 1 and no ``fsync``, which
      are git's defaults. With ``core.sharedRepository`` set, new objects and
      their directories do not get the group's permissions.
    - Refs are not read. Objects replaced through ``refs/replace/`` are
      returned as they are stored, and :meth:`is_replaced` is always false.
    - Nothing is fetched. Objects that a partial clone left out are missing,
      and :meth:`has_promisor_remote` is always false.

    Args:
        objects_dir: The directory, usually ``.git/objects``.
        algo: The repository's hash algorithm.

    Raises:
        OSError: If ``objects_dir`` is not a directory that can be opened.
    """

    def __init__(self, objects_dir: str | PathLike[str], algo: HashAlgo) -> None:
        self._objects = store = FileStore(objects_dir, algo)
        self._objects_dir = store.objects_dir

    @property
    def objects_dir(self) -> Path:
        """The object directory, absolute and without symbolic links."""
        return self._objects_dir
