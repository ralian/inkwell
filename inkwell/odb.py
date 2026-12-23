"""Git objects, their IDs, and the interface of an object store.

The types and :func:`hash_object` are implemented in Rust, in
``rust/inkwell/src/odb.rs`` and ``hash.rs``.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Optional, Tuple

from inkwell._native import HashAlgo, ObjectId, ObjectType, hash_object

__all__ = ["HashAlgo", "ObjectId", "ObjectStore", "ObjectType", "hash_object"]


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
    def read_object(self, oid: ObjectId) -> Optional[Tuple[ObjectType, bytes]]:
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
