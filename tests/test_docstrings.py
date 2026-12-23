"""Every public name must have a docstring that describes its arguments."""

import inspect

import pytest

from inkwell import object_name, odb, refs, repository

CONSTRUCTORS = {
    odb.ObjectId: {"algo", "raw"},
    odb.FileObjectStore: {"objects_dir", "algo"},
    refs.FileRefStore: {"git_dir", "algo", "log_refs"},
    repository.Repository: {"git_dir", "worktree", "algo", "log_refs", "config"},
}


def public_api():
    """The exported names and the public members of exported classes."""
    for module in (object_name, odb, refs, repository):
        for owner in module.__all__:
            value = getattr(module, owner)
            if value is refs.RefValue:  # A type alias.
                continue
            yield pytest.param(value, id=f"{module.__name__}.{owner}")
            if not inspect.isclass(value) or issubclass(value, Exception):
                continue
            fields = getattr(value, "__dataclass_fields__", {})
            for name in dir(value):
                member = getattr(value, name)
                if name.startswith("_") or name in fields or isinstance(member, value):
                    continue
                yield pytest.param(member, id=f"{module.__name__}.{owner}.{name}")


@pytest.mark.parametrize("value", list(public_api()))
def test_docstrings_describe_arguments(value):
    assert value.__doc__
    if inspect.isroutine(value):
        parameters = inspect.signature(value).parameters.keys() - {"self"}
    elif hasattr(value, "__dataclass_fields__"):
        parameters = value.__dataclass_fields__.keys()
    else:
        parameters = CONSTRUCTORS.get(value, set()) if inspect.isclass(value) else set()
    assert [p for p in parameters if f"{p}: " not in value.__doc__] == []
