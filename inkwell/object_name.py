"""The names of objects, such as ``HEAD~2``, ``v1.0^{tree}`` or ``HEAD:src``.

:class:`inkwell.repository.Repository` resolves them, with
:meth:`~inkwell.repository.Repository.resolve_name`. This module has the values
and exceptions that its methods use. ``gitrevisions(7)`` describes the names.

Implemented in Rust, in ``rust/inkwell/src/object_name/``.
"""

from __future__ import annotations

from dataclasses import dataclass

from inkwell._native import (
    AmbiguousNameError,
    Candidate,
    Expect,
    NoTrackingError,
    ObjectId,
    ObjectNameError,
    PathNotFoundError,
    SymlinkError,
    approxidate,
    tag_ref,
)

__all__ = [
    "AmbiguousNameError",
    "Candidate",
    "Expect",
    "NameOptions",
    "NoTrackingError",
    "ObjectNameError",
    "PathNotFoundError",
    "RefMatch",
    "ResolvedName",
    "SymlinkError",
    "approxidate",
    "tag_ref",
]


@dataclass(frozen=True)
class NameOptions:
    """How to resolve a name.

    Args:
        expect: What to prefer if a short ID is ambiguous.
        follow_symlinks: In ``<rev>:<path>``, follow symbolic links inside the
            tree.
        require_path: Only accept names with a path.
        within_reflog: Fail if a reflog does not go back to the time in
            ``@{...}``, instead of using its oldest value with a warning.
        prefix: The current directory, relative to the top of the work tree
            (``""`` is the top), for paths that start with ``./`` or ``../``.
            ``None`` refuses such paths.
        now: The current time for ``@{yesterday}`` and the like, in seconds
            since the epoch. ``None`` asks the system.
    """

    expect: Expect | None = None
    follow_symlinks: bool = False
    require_path: bool = False
    within_reflog: bool = False
    prefix: str | None = None
    now: int | None = None


@dataclass(frozen=True)
class ResolvedName:
    """What a name leads to.

    Args:
        oid: The object. A name that is a whole ID is not looked up, so the
            object may not exist.
        mode: The mode in the tree or index, such as ``0o100644``, if the name
            has a path.
        path: The path in the tree or index, if the name has one. Symbolic
            links are not followed here.
        warnings: What git would print as warnings, such as ``refname 'x' is
            ambiguous.``
    """

    oid: ObjectId
    mode: int | None
    path: str | None
    warnings: list[str]


@dataclass(frozen=True)
class RefMatch:
    """A ref that a short name can mean.

    Args:
        name: The full name.
        target: The ref that ``name`` leads to if it is symbolic, else
            ``name``.
        oid: The value.
    """

    name: str
    target: str
    oid: ObjectId
