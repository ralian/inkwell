"""Fixtures for tests that compare with the installed git."""

import os
import subprocess

import pytest

from inkwell.odb import HashAlgo

IDENTITY = {
    f"GIT_{role}_{key}": value
    for role in ("AUTHOR", "COMMITTER")
    for key, value in [("NAME", "A"), ("EMAIL", "a@example.com")]
}


def git(root, *args, stdin=b"", check=True):
    """Run git in ``root`` and return what it prints, or fails with."""
    run = subprocess.run(
        ["git", "-C", str(root), *args],
        input=stdin,
        capture_output=True,
        check=check,
        env={**os.environ, **IDENTITY, "GIT_CONFIG_GLOBAL": os.devnull},
    )
    return run.stdout if check else run


@pytest.fixture(params=[HashAlgo.SHA1, HashAlgo.SHA256], ids=lambda algo: algo.name)
def algo(request):
    return request.param


@pytest.fixture
def repo(algo, tmp_path):
    git(tmp_path, "init", "-q", "-b", "main", f"--object-format={algo.name}")
    return tmp_path
