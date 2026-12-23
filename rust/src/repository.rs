//! `inkwell::repository` for Python, with git's usual files as its stores.
//! `inkwell/repository.py` wraps it.

use std::io;
use std::path::PathBuf;

use inkwell::read_cache::{IndexConfig, IndexRepository};
use inkwell::repository;
use pyo3::prelude::*;

use crate::odb::{self, HashAlgo, Object, ObjectId, ObjectType};
use crate::refs::{self, LogRefs, RefList, RefUpdate, ReflogEntry, Text, Value};

/// The repository behind ``inkwell.repository.Repository``, which documents
/// it.
///
/// Args:
///     git_dir: The git directory.
///     worktree: The top of the work tree.
///     algo: The repository's hash algorithm.
///     log_refs: Which refs get a reflog.
#[pyclass(module = "inkwell._native", frozen)]
pub struct Repository {
    algo: HashAlgo,
    repo: repository::Repository,
}

#[pymethods]
impl Repository {
    #[new]
    fn new(
        py: Python<'_>,
        git_dir: PathBuf,
        worktree: PathBuf,
        algo: HashAlgo,
        log_refs: LogRefs,
    ) -> io::Result<Self> {
        let (config, options) = (IndexConfig::default(), log_refs.options());
        let open =
            || repository::Repository::open(&git_dir, &worktree, algo.into(), config, options);
        let repo = py.detach(open)?;
        Ok(Self { algo, repo })
    }

    #[getter]
    fn git_dir(&self) -> PathBuf {
        self.repo.git_dir().to_owned()
    }

    #[getter]
    fn worktree(&self) -> PathBuf {
        self.repo.worktree().to_owned()
    }

    #[getter]
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    fn has_object(&self, py: Python<'_>, oid: &ObjectId) -> PyResult<bool> {
        odb::has_object(py, &self.repo, self.algo, oid)
    }

    fn read_object<'py>(&self, py: Python<'py>, oid: &ObjectId) -> PyResult<Option<Object<'py>>> {
        odb::read_object(py, &self.repo, self.algo, oid)
    }

    fn write_object(&self, py: Python<'_>, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        odb::write_object(py, &self.repo, self.algo, kind, data)
    }

    fn read_ref(&self, py: Python<'_>, name: Text) -> PyResult<Option<Value>> {
        refs::read_ref(py, &self.repo, self.algo, name)
    }

    fn list_refs(&self, py: Python<'_>, prefix: Text) -> PyResult<RefList> {
        refs::list_refs(py, &self.repo, self.algo, prefix)
    }

    fn update_refs(&self, py: Python<'_>, updates: Vec<RefUpdate>) -> PyResult<()> {
        refs::update_refs(py, &self.repo, updates)
    }

    fn read_reflog(&self, py: Python<'_>, name: Text) -> PyResult<Option<Vec<ReflogEntry>>> {
        refs::read_reflog(py, &self.repo, self.algo, name)
    }
}
