"""A git repository: its objects and refs together.

Implemented in Rust, in ``rust/inkwell/src/repository.rs``.
"""

from __future__ import annotations

from os import PathLike
from pathlib import Path

from inkwell import _native
from inkwell._native import HashAlgo, LogRefs
from inkwell.odb import _NativeObjectStore
from inkwell.refs import _NativeRefStore

__all__ = ["Repository"]


class Repository(_NativeObjectStore, _NativeRefStore):
    """The objects and refs in a git directory, with a work tree.

    It is both an :class:`~inkwell.odb.ObjectStore` and a
    :class:`~inkwell.refs.RefStore`, and behaves like
    :class:`~inkwell.odb.FileObjectStore` and
    :class:`~inkwell.refs.FileRefStore`, except that :meth:`update_refs` first
    checks the new values: each object must exist, and ``HEAD`` and branches
    need a commit. Otherwise it raises
    :class:`~inkwell.refs.InvalidRefError`.

    Nothing is discovered and no configuration is read. The index cannot be
    used from Python yet, nor can stores written in Python.

    Args:
        git_dir: The git directory, usually ``.git``.
        worktree: The top of the work tree.
        algo: The repository's hash algorithm.
        log_refs: Which refs get a reflog when they are first changed.

    Raises:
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
    ) -> None:
        self._objects = self._refs = store = _native.Repository(
            git_dir, worktree, algo, log_refs
        )
        self._worktree = store.worktree

    @property
    def worktree(self) -> Path:
        """The top of the work tree, absolute and without symbolic links."""
        return self._worktree
