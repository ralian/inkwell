"""Git refs, reflogs, and ref stores.

The store behind :class:`FileRefStore`, the enums and the exceptions are
implemented in Rust, in ``rust/inkwell/src/refs/``.

Names are full names, such as ``HEAD`` or ``refs/heads/main``. Names,
messages and committers that are not UTF-8 are escaped as Python does for file
names, with ``surrogateescape``.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from collections.abc import Iterable
from dataclasses import dataclass
from os import PathLike
from pathlib import Path
from typing import Union

from inkwell import _native
from inkwell._native import (
    BrokenRefError,
    Change,
    Expected,
    HashAlgo,
    InvalidRefError,
    LogRefs,
    ObjectId,
    RefChangedError,
    RefConflictError,
    RefError,
    RefLockedError,
)

__all__ = [
    "BrokenRefError",
    "Change",
    "Expected",
    "FileRefStore",
    "InvalidRefError",
    "LogRefs",
    "Ref",
    "RefChangedError",
    "RefConflictError",
    "RefError",
    "RefList",
    "RefLockedError",
    "RefLog",
    "RefStore",
    "RefUpdate",
    "RefValue",
    "ReflogEntry",
    "ResolvedRef",
]

#: What a ref contains: the ID of an object, or for a symbolic ref the name of
#: another ref, which may not exist.
RefValue = Union[ObjectId, str]

_MAX_SYMREF_DEPTH = 5


@dataclass(frozen=True)
class Ref:
    """A ref found by :meth:`RefStore.list_refs`.

    Args:
        name: The full name.
        value: What it contains.
        peeled: The object that the annotated tag in ``value`` leads to, if
            the store has it on record. ``None`` says nothing about the object.
    """

    name: str
    value: RefValue
    peeled: ObjectId | None = None


@dataclass(frozen=True)
class RefList:
    """The result of :meth:`RefStore.list_refs`.

    Args:
        refs: The refs, sorted by the bytes of their names.
        problems: Why others could not be read, or have names that are not
            allowed.
    """

    refs: list[Ref]
    problems: list[RefError | OSError]


@dataclass(frozen=True)
class RefLog:
    """What an update writes to the reflogs of the refs it changes.

    Args:
        committer: Who makes the change and when, as in a commit:
            ``Name <email> 1700000000 +0100``.
        message: Why. White space, including line breaks, becomes single
            spaces.
        create: Start a reflog even if the store's settings would not.
    """

    committer: str
    message: str
    create: bool = False


@dataclass(frozen=True)
class RefUpdate:
    """A change to one ref.

    Args:
        name: The full name.
        new: The new value, or a :class:`Change`.
        expected: The value that must be there now, or an :class:`Expected`.
        follow: If ``name`` is a symbolic ref, update the ref it leads to
            instead of ``name`` itself.
        log: What to write to the reflog, or ``None`` to write nothing.
    """

    name: str
    new: RefValue | Change
    expected: RefValue | Expected = Expected.ANY
    follow: bool = True
    log: RefLog | None = None


@dataclass(frozen=True)
class ReflogEntry:
    """One change in a reflog.

    Args:
        old: The value before, or the null ID if the ref was created.
        new: The value after, or the null ID if the ref was deleted.
        committer: Who made the change: ``Name <email>``.
        time: When, in seconds since the epoch.
        time_zone: The time zone as git writes it: ``-130`` for ``-0130``.
        message: Why, in one line. It may be empty.
    """

    old: ObjectId
    new: ObjectId
    committer: str
    time: int
    time_zone: int
    message: str


@dataclass(frozen=True)
class ResolvedRef:
    """Where a name leads: the result of :meth:`RefStore.resolve_ref`.

    Args:
        name: The last ref, which is not symbolic.
        oid: The object it points to, or ``None`` if the ref does not exist,
            such as the branch of a repository without commits.
    """

    name: str
    oid: ObjectId | None


class RefStore(ABC):
    """The refs of a repository and their reflogs.

    This is the Python form of the Rust trait ``inkwell::refs::RefStore``.
    Methods raise :class:`RefError` or one of its subclasses, and
    :class:`OSError` if reading or writing fails.
    """

    @property
    @abstractmethod
    def hash_algo(self) -> HashAlgo:
        """The repository's hash algorithm."""

    @abstractmethod
    def read_ref(self, name: str) -> RefValue | None:
        """Read a ref without following it.

        Args:
            name: The full name.

        Returns:
            What the ref contains, or ``None`` if it does not exist.
        """

    @abstractmethod
    def list_refs(self, prefix: str = "") -> RefList:
        """List the refs below ``refs/``, without following them.

        ``HEAD`` and others at the top are not listed. Whether the objects
        exist is not checked.

        Args:
            prefix: How the names must start. It need not end in ``/``.

        Returns:
            The refs, and the problems with others.
        """

    @abstractmethod
    def update_refs(self, updates: Iterable[RefUpdate]) -> None:
        """Make all of the changes, or none if one of them is not possible.

        Everything is checked before the first change. An :class:`OSError`
        after that, or a crash, can leave some of the changes made.

        Args:
            updates: The changes. No ref may be changed twice, also not
                through a symbolic ref.
        """

    @abstractmethod
    def read_reflog(self, name: str) -> list[ReflogEntry] | None:
        """Read a reflog. Damaged lines are left out, as in git.

        Args:
            name: The full name. Symbolic refs have their own reflog.

        Returns:
            The entries, oldest first, or ``None`` if the ref has no reflog.
        """

    def resolve_ref(self, name: str) -> ResolvedRef:
        """Follow symbolic refs to the end.

        Args:
            name: The full name to start from.

        Returns:
            The last ref and its object.

        Raises:
            BrokenRefError: If there are too many symbolic refs, or they form
                a loop.
        """
        current = name
        for _ in range(_MAX_SYMREF_DEPTH):
            value = self.read_ref(current)
            if not isinstance(value, str):
                return ResolvedRef(current, value)
            current = value
        raise BrokenRefError(f"too many symbolic refs from {name!r}")


class _NativeRefStore(RefStore):
    """The methods of ref stores that are implemented in Rust."""

    _refs: _native.FileRefStore | _native.Repository

    @property
    def hash_algo(self) -> HashAlgo:
        """The hash algorithm the store was opened with."""
        return self._refs.hash_algo

    @property
    def git_dir(self) -> Path:
        """The git directory, absolute and without symbolic links."""
        return self._refs.git_dir

    def read_ref(self, name: str) -> RefValue | None:
        """Read a loose or packed ref without following it.

        Args:
            name: The full name.

        Returns:
            What the ref contains, or ``None`` if it does not exist.
        """
        return self._refs.read_ref(name)

    def list_refs(self, prefix: str = "") -> RefList:
        """List the refs below ``refs/``, without following them.

        ``HEAD`` and others at the top are not listed. Whether the objects
        exist is not checked.

        Args:
            prefix: How the names must start. It need not end in ``/``.

        Returns:
            The refs, and the problems with others.
        """
        refs, problems = self._refs.list_refs(prefix)
        return RefList([Ref(*fields) for fields in refs], problems)

    def update_refs(self, updates: Iterable[RefUpdate]) -> None:
        """Make all of the changes, or none if one of them is not possible.

        Everything is locked and checked before the first change. An
        :class:`OSError` after that, or a crash, can leave some of the changes
        made.

        Args:
            updates: The changes. No ref may be changed twice, also not
                through a symbolic ref.
        """
        self._refs.update_refs(list(updates))

    def read_reflog(self, name: str) -> list[ReflogEntry] | None:
        """Read a reflog. Damaged lines are left out, as in git.

        Args:
            name: The full name. Symbolic refs have their own reflog.

        Returns:
            The entries, oldest first, or ``None`` if the ref has no reflog.
        """
        entries = self._refs.read_reflog(name)
        if entries is None:
            return None
        return [ReflogEntry(*fields) for fields in entries]


class FileRefStore(_NativeRefStore):
    """The refs in a git directory: loose files, ``packed-refs`` and reflogs.

    Behavior to know about:

    - An update of ``HEAD`` changes the branch it points to, and is logged for
      both. An update of that branch is logged for ``HEAD`` too.
    - Objects are not checked. A ref can be set to one that does not exist.
      :class:`inkwell.repository.Repository` checks this.
    - Hooks are not run, and nothing is synced to disk.
    - The repository's configuration is not read. New files get the permissions
      the umask gives. A locked ref is tried again for 100 ms, and
      ``packed-refs`` for one second.

    Args:
        git_dir: The git directory, usually ``.git``.
        algo: The repository's hash algorithm.
        log_refs: Which refs get a reflog when they are first changed.

    Raises:
        OSError: If ``git_dir`` cannot be opened, belongs to a linked work
            tree, or has its refs in ``reftable`` format.
    """

    def __init__(
        self,
        git_dir: str | PathLike[str],
        algo: HashAlgo,
        *,
        log_refs: LogRefs = LogRefs.NORMAL,
    ) -> None:
        self._refs = _native.FileRefStore(git_dir, algo, log_refs)
