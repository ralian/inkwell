//! `inkwell::repository` for Python, with git's usual files as its stores.
//! `inkwell/repository.py` wraps it.

use std::io;
use std::path::PathBuf;

use inkwell::object_name::NameSettings;
use inkwell::read_cache::{IndexConfig, IndexRepository};
use inkwell::repository;
use pyo3::prelude::*;

use crate::object_name::{self, NameContext, Options, RefMatch, Resolved};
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
///     config: The settings that names of objects depend on.
#[pyclass(module = "inkwell._native", frozen)]
pub struct Repository {
    algo: HashAlgo,
    repo: repository::Repository,
    names: NameSettings,
}

impl Repository {
    fn names(&self) -> NameContext<'_> {
        NameContext {
            repo: &self.repo,
            settings: &self.names,
            algo: self.algo,
        }
    }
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
        config: Vec<(Text, Option<Text>)>,
    ) -> PyResult<Self> {
        let names = object_name::settings(algo, config)?;
        let (config, options) = (IndexConfig::default(), log_refs.options());
        let open =
            || repository::Repository::open(&git_dir, &worktree, algo.into(), config, options);
        let repo = py.detach(open)?;
        Ok(Self { algo, repo, names })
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

    fn object_type(&self, py: Python<'_>, oid: &ObjectId) -> PyResult<Option<ObjectType>> {
        odb::object_type(py, &self.repo, self.algo, oid)
    }

    fn find_prefix(&self, py: Python<'_>, prefix: &str) -> PyResult<Vec<ObjectId>> {
        odb::find_prefix(py, &self.repo, self.algo, prefix)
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

    fn resolve_name(&self, py: Python<'_>, name: Text, options: Options) -> PyResult<Resolved> {
        self.names().resolve(py, &name, options)
    }

    fn resolve_merge_base(
        &self,
        py: Python<'_>,
        name: Text,
        options: Options,
    ) -> PyResult<ObjectId> {
        self.names().resolve_merge_base(py, &name, options)
    }

    fn merge_bases(
        &self,
        py: Python<'_>,
        one: &ObjectId,
        two: &ObjectId,
    ) -> PyResult<Vec<ObjectId>> {
        odb::check_algo(self.algo, one)?;
        odb::check_algo(self.algo, two)?;
        self.names().merge_bases(py, one, two)
    }

    fn peel(&self, py: Python<'_>, oid: &ObjectId, kind: Option<ObjectType>) -> PyResult<ObjectId> {
        odb::check_algo(self.algo, oid)?;
        self.names().peel(py, oid, kind)
    }

    fn abbreviate(
        &self,
        py: Python<'_>,
        oid: &ObjectId,
        min_length: Option<usize>,
    ) -> PyResult<String> {
        odb::check_algo(self.algo, oid)?;
        self.names().abbreviate(py, oid, min_length)
    }

    fn interpret_branch_name(
        &self,
        py: Python<'_>,
        name: Text,
        kinds: (bool, bool, bool, bool),
    ) -> PyResult<Option<(Text, Text)>> {
        self.names().interpret_branch_name(py, &name, kinds)
    }

    fn dwim_ref(&self, py: Python<'_>, name: Text) -> PyResult<Vec<RefMatch>> {
        self.names().expand(py, &name, false)
    }

    fn dwim_log(&self, py: Python<'_>, name: Text) -> PyResult<Vec<RefMatch>> {
        self.names().expand(py, &name, true)
    }

    fn shorten_ref(&self, py: Python<'_>, name: Text, strict: bool) -> PyResult<Text> {
        self.names().shorten_ref(py, &name, strict)
    }

    fn upstream(&self, py: Python<'_>, branch: Text) -> PyResult<Text> {
        self.names().upstream(py, &branch)
    }

    fn push_target(&self, py: Python<'_>, branch: Text) -> PyResult<Text> {
        self.names().push_target(py, &branch)
    }

    fn branch_ref(&self, py: Python<'_>, name: Text) -> PyResult<Text> {
        self.names().branch_ref(py, &name)
    }
}
