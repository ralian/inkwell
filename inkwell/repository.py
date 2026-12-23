"""A git repository: its objects and refs together.

Implemented in Rust, in ``rust/inkwell/src/repository.rs``.
"""

from __future__ import annotations

from collections.abc import Iterable
from os import PathLike
from pathlib import Path

from inkwell import _native
from inkwell._native import HashAlgo, LogRefs, ObjectId, ObjectType
from inkwell.object_name import NameOptions, RefMatch, ResolvedName
from inkwell.odb import _NativeObjectStore
from inkwell.refs import _NativeRefStore

__all__ = ["Repository"]

_DEFAULT_OPTIONS = NameOptions()


class Repository(_NativeObjectStore, _NativeRefStore):
    """The objects and refs in a git directory, with a work tree.

    It is both an :class:`~inkwell.odb.ObjectStore` and a
    :class:`~inkwell.refs.RefStore`, and behaves like
    :class:`~inkwell.odb.FileObjectStore` and
    :class:`~inkwell.refs.FileRefStore`, except that :meth:`update_refs` first
    checks the new values: each object must exist, and ``HEAD`` and branches
    need a commit. Otherwise it raises
    :class:`~inkwell.refs.InvalidRefError`.

    It also resolves the names of objects, such as ``HEAD~2`` or ``HEAD:src``,
    and shortens IDs and the names of refs.

    Nothing is discovered and no configuration is read. The index can only be
    used from Python through names such as ``:path``, and stores written in
    Python cannot be used here.

    Args:
        git_dir: The git directory, usually ``.git``.
        worktree: The top of the work tree.
        algo: The repository's hash algorithm.
        log_refs: Which refs get a reflog when they are first changed.
        config: Settings as pairs of a key and a value, in the order of
            ``git config --list -z``. ``None`` is a key without ``=``. Names of
            objects depend on ``branch.*``, ``remote.*``, ``url.*``,
            ``push.default``, ``core.abbrev``, ``core.disambiguate`` and
            ``core.warnAmbiguousRefs``. Others are ignored.

    Raises:
        ValueError: If git would not accept one of these settings.
        OSError: If one of the directories cannot be opened, or ``git_dir``
            belongs to a linked work tree or has its refs in ``reftable``
            format.
    """

    def __init__(
        self,
        git_dir: str | PathLike[str],
        worktree: str | PathLike[str],
        algo: HashAlgo,
        *,
        log_refs: LogRefs = LogRefs.NORMAL,
        config: Iterable[tuple[str, str | None]] = (),
    ) -> None:
        self._objects = self._refs = self._names = store = _native.Repository(
            git_dir, worktree, algo, log_refs, list(config)
        )
        self._worktree = store.worktree

    @property
    def worktree(self) -> Path:
        """The top of the work tree, absolute and without symbolic links."""
        return self._worktree

    def resolve_name(
        self, name: str, options: NameOptions = _DEFAULT_OPTIONS
    ) -> ResolvedName:
        """Find the object that a name means, as ``git rev-parse`` does.

        Args:
            name: Any name from ``gitrevisions(7)`` for a single object.
            options: How to resolve it.

        Returns:
            The object, with its path and mode if the name has a path.

        Raises:
            ObjectNameError: If the name does not lead to an object. The
                subclasses tell more about the reason.
        """
        return ResolvedName(*self._names.resolve_name(name, options))

    def resolve_merge_base(
        self, name: str, options: NameOptions = _DEFAULT_OPTIONS
    ) -> ObjectId:
        """Resolve a name, or ``A...B`` to the merge base of two commits.

        Args:
            name: The name. An empty side of ``...`` is ``HEAD``.
            options: How to resolve it, or both sides of it.

        Returns:
            The object.

        Raises:
            ObjectNameError: If there is no such object, or not exactly one
                merge base.
        """
        return self._names.resolve_merge_base(name, options)

    def merge_bases(self, one: ObjectId, two: ObjectId) -> list[ObjectId]:
        """Find the best common ancestors of two commits.

        Args:
            one: A commit.
            two: Another commit.

        Returns:
            The commits, newest first. There are none if the histories have
            nothing in common.
        """
        return self._names.merge_bases(one, two)

    def peel(self, oid: ObjectId, kind: ObjectType | None = None) -> ObjectId:
        """Follow tags, and commits to their trees, to an object of a type.

        Args:
            oid: Where to start.
            kind: The type, or ``None`` for the first object that is not a
                tag.

        Returns:
            The object.

        Raises:
            ObjectNameError: If an object is missing, or none has the type.
        """
        return self._names.peel(oid, kind)

    def abbreviate(self, oid: ObjectId, min_length: int | None = None) -> str:
        """Shorten an ID so that no other object's ID starts like it.

        Args:
            oid: The ID. The object need not exist.
            min_length: The fewest digits, or ``None`` for ``core.abbrev``,
                which by default depends on the number of objects. 0 gives
                all digits.

        Returns:
            The first digits of the ID.
        """
        return self._names.abbreviate(oid, min_length)

    def interpret_branch_name(
        self,
        name: str,
        *,
        local: bool = True,
        remote: bool = True,
        head: bool = True,
        other: bool = True,
    ) -> tuple[str, str] | None:
        """Expand ``@``, ``@{-1}``, ``@{upstream}`` or ``@{push}``.

        Args:
            name: A name that starts with one of these, or with a branch and
                one of the last two.
            local: Accept local branches as the result.
            remote: Accept remote-tracking branches as the result.
            head: Accept ``@`` for ``HEAD``.
            other: Accept upstream branches elsewhere.

        Returns:
            The short name that the start stands for, and the rest of
            ``name``. ``None`` if there is nothing to expand.

        Raises:
            NoTrackingError: If there is no such upstream branch.
        """
        kinds = (local, remote, head, other)
        return self._names.interpret_branch_name(name, kinds)

    def dwim_ref(self, name: str) -> list[RefMatch]:
        """Find the refs that a short name can mean.

        Args:
            name: A short or full name, or one such as ``@{u}``.

        Returns:
            The refs, the one that git uses first. Only that one if
            ``core.warnAmbiguousRefs`` is off. Broken refs are left out.
        """
        return [RefMatch(*fields) for fields in self._names.dwim_ref(name)]

    def dwim_log(self, name: str) -> list[RefMatch]:
        """Find the refs with a reflog that a short name can mean.

        Args:
            name: A short or full name, or one such as ``@{u}``.

        Returns:
            The refs, like :meth:`dwim_ref`. If only the target of a symbolic
            ref has a reflog, the target is the name.
        """
        return [RefMatch(*fields) for fields in self._names.dwim_log(name)]

    def shorten_ref(self, name: str, *, strict: bool = False) -> str:
        """Find the shortest name that still means a ref.

        Args:
            name: The full name.
            strict: No other ref may have the short name, even if git would
                prefer this one.

        Returns:
            The short name.
        """
        return self._names.shorten_ref(name, strict)

    def upstream(self, branch: str = "HEAD") -> str:
        """Find the ref that a branch is merged with, ``@{upstream}``.

        Args:
            branch: The short name of the branch. ``HEAD`` is the current one.

        Returns:
            The full name of the ref, which may not exist.

        Raises:
            NoTrackingError: If there is none.
        """
        return self._names.upstream(branch)

    def push_target(self, branch: str = "HEAD") -> str:
        """Find the ref that shows where a branch is pushed to, ``@{push}``.

        Args:
            branch: The short name of the branch. ``HEAD`` is the current one.

        Returns:
            The full name of the ref, which may not exist.

        Raises:
            NoTrackingError: If there is none.
        """
        return self._names.push_target(branch)

    def branch_ref(self, name: str) -> str:
        """Get the full name of a branch to create or use.

        Args:
            name: A short name, or one such as ``@{-1}``.

        Returns:
            The name with ``refs/heads/`` before it.

        Raises:
            InvalidRefError: If no branch may have the name.
        """
        return self._names.branch_ref(name)
