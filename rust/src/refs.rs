//! `inkwell::refs` for Python. `inkwell/refs.py` defines the values that are
//! passed in and out, the `RefStore` base class, and `FileRefStore`, which
//! wraps the one here. The methods of all native ref stores are the
//! functions at the end.

use std::io;
use std::path::PathBuf;

use inkwell::refs::{self, RefStore};
use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyString};

use crate::odb::{HashAlgo, ObjectId};

create_exception!(
    inkwell.refs,
    RefError,
    PyException,
    "A ref could not be read or updated. File system errors are :class:`OSError` instead."
);
create_exception!(
    inkwell.refs,
    InvalidRefError,
    RefError,
    "A name is not allowed, an update makes no sense, or a new value is not a suitable object."
);
create_exception!(
    inkwell.refs,
    BrokenRefError,
    RefError,
    "A ref exists but is damaged, or symbolic refs lead in a circle."
);
create_exception!(
    inkwell.refs,
    RefChangedError,
    RefError,
    "A ref does not have the value that an update expects."
);
create_exception!(
    inkwell.refs,
    RefConflictError,
    RefError,
    "A name is a directory of another ref, such as ``refs/heads/a`` and ``refs/heads/a/b``."
);
create_exception!(
    inkwell.refs,
    RefLockedError,
    RefError,
    "Another process has locked a ref. Trying again later can help."
);

/// What an update does other than setting a value.
#[pyclass(
    module = "inkwell.refs",
    eq,
    frozen,
    hash,
    from_py_object,
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Change {
    /// Delete the ref and its reflog. A ref that does not exist is no error
    /// unless a value is expected.
    Delete,
    /// Change nothing, only check the expected value.
    Verify,
}

/// What an update expects to find other than a certain value.
#[pyclass(
    module = "inkwell.refs",
    eq,
    frozen,
    hash,
    from_py_object,
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Expected {
    /// Anything, or no ref.
    Any,
    /// No ref.
    Missing,
}

/// Which refs get a reflog when they are first changed
/// (``core.logAllRefUpdates``). An existing reflog is always continued.
#[pyclass(
    module = "inkwell.refs",
    eq,
    frozen,
    hash,
    from_py_object,
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogRefs {
    /// None: git's default for bare repositories.
    None,
    /// ``HEAD``, branches, remote branches and notes: git's default for
    /// repositories with a work tree.
    Normal,
    /// All refs.
    Always,
}

impl LogRefs {
    pub fn options(self) -> refs::FileRefOptions {
        refs::FileRefOptions {
            log_refs: match self {
                Self::None => refs::LogRefs::None,
                Self::Normal => refs::LogRefs::Normal,
                Self::Always => refs::LogRefs::Always,
            },
            ..refs::FileRefOptions::default()
        }
    }
}

/// Bytes that are usually UTF-8, as a `str`. Others are escaped as in
/// Python's file names (`surrogateescape`), and survive the way back.
pub struct Text(pub Vec<u8>);

impl<'py> FromPyObject<'_, 'py> for Text {
    type Error = PyErr;

    fn extract(object: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        let py = object.py();
        let text = object.cast::<PyString>()?;
        let args = ("utf-8", "surrogateescape");
        let bytes = text.call_method1(intern!(py, "encode"), args)?;
        Ok(Self(bytes.extract()?))
    }
}

impl<'py> IntoPyObject<'py> for Text {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {
        let args = ("utf-8", "surrogateescape");
        PyBytes::new(py, &self.0).call_method1(intern!(py, "decode"), args)
    }
}

/// `refs::RefValue`: an ID, or the name that a symbolic ref points to.
#[derive(FromPyObject, IntoPyObject)]
pub enum Value {
    Id(ObjectId),
    Symbolic(Text),
}

impl Value {
    fn new(algo: HashAlgo, value: refs::RefValue) -> Self {
        match value {
            refs::RefValue::Id(oid) => Self::Id(ObjectId { algo, oid }),
            refs::RefValue::Symbolic(target) => Self::Symbolic(Text(target)),
        }
    }
}

impl From<Value> for refs::RefValue {
    fn from(value: Value) -> Self {
        match value {
            Value::Id(id) => Self::Id(id.oid),
            Value::Symbolic(target) => Self::Symbolic(target.0),
        }
    }
}

#[derive(FromPyObject)]
enum NewValue {
    Change(Change),
    Value(Value),
}

#[derive(FromPyObject)]
enum OldValue {
    Expected(Expected),
    Value(Value),
}

/// The attributes of `inkwell.refs.RefLog`.
#[derive(FromPyObject)]
struct RefLog {
    committer: Text,
    message: Text,
    create: bool,
}

/// The attributes of `inkwell.refs.RefUpdate`.
#[derive(FromPyObject)]
pub struct RefUpdate {
    name: Text,
    new: NewValue,
    expected: OldValue,
    follow: bool,
    log: Option<RefLog>,
}

impl From<RefUpdate> for refs::RefUpdate {
    fn from(update: RefUpdate) -> Self {
        Self {
            name: update.name.0,
            change: match update.new {
                NewValue::Change(Change::Delete) => refs::Change::Delete,
                NewValue::Change(Change::Verify) => refs::Change::Verify,
                NewValue::Value(value) => refs::Change::Set(value.into()),
            },
            expected: match update.expected {
                OldValue::Expected(Expected::Any) => refs::Expected::Any,
                OldValue::Expected(Expected::Missing) => refs::Expected::Missing,
                OldValue::Value(value) => refs::Expected::Value(value.into()),
            },
            follow: update.follow,
            log: update.log.map(|log| refs::RefLog {
                committer: log.committer.0,
                message: log.message.0,
                create: log.create,
            }),
        }
    }
}

pub fn to_py_err(error: refs::RefError) -> PyErr {
    use refs::RefError as E;

    let message = error.to_string();
    match error {
        E::InvalidName { .. }
        | E::InvalidUpdate { .. }
        | E::Duplicate { .. }
        | E::MissingObject { .. }
        | E::NotCommit { .. } => InvalidRefError::new_err(message),
        E::Broken { .. } | E::TooDeep { .. } => BrokenRefError::new_err(message),
        E::Exists { .. } | E::Missing { .. } | E::Changed { .. } => {
            RefChangedError::new_err(message)
        }
        E::Conflict { .. } => RefConflictError::new_err(message),
        E::Locked { error, .. } if error.is_held() => RefLockedError::new_err(message),
        E::Locked { error, .. } => io::Error::new(io::Error::from(error).kind(), message).into(),
        E::Object { error, .. } | E::Io { error, .. } => {
            io::Error::new(error.kind(), message).into()
        }
        _ => RefError::new_err(message),
    }
}

/// The store behind ``inkwell.refs.FileRefStore``, which documents it.
///
/// Args:
///     git_dir: The git directory.
///     algo: The repository's hash algorithm.
///     log_refs: Which refs get a reflog.
#[pyclass(module = "inkwell._native", frozen)]
pub struct FileRefStore {
    algo: HashAlgo,
    store: refs::FileRefStore,
}

#[pymethods]
impl FileRefStore {
    #[new]
    fn new(
        py: Python<'_>,
        git_dir: PathBuf,
        algo: HashAlgo,
        log_refs: LogRefs,
    ) -> io::Result<Self> {
        let options = log_refs.options();
        let store = py.detach(|| refs::FileRefStore::open(&git_dir, algo.into(), options))?;
        Ok(Self { algo, store })
    }

    #[getter]
    fn git_dir(&self) -> PathBuf {
        self.store.git_dir().to_owned()
    }

    #[getter]
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    fn read_ref(&self, py: Python<'_>, name: Text) -> PyResult<Option<Value>> {
        read_ref(py, &self.store, self.algo, name)
    }

    fn list_refs(&self, py: Python<'_>, prefix: Text) -> PyResult<RefList> {
        list_refs(py, &self.store, self.algo, prefix)
    }

    fn update_refs(&self, py: Python<'_>, updates: Vec<RefUpdate>) -> PyResult<()> {
        update_refs(py, &self.store, updates)
    }

    fn read_reflog(&self, py: Python<'_>, name: Text) -> PyResult<Option<Vec<ReflogEntry>>> {
        read_reflog(py, &self.store, self.algo, name)
    }
}

/// The fields of `inkwell.refs.Ref`, in order.
type Ref = (Text, Value, Option<ObjectId>);

/// The fields of `inkwell.refs.RefList`, in order.
pub type RefList = (Vec<Ref>, Vec<Py<PyAny>>);

/// The fields of `inkwell.refs.ReflogEntry`, in order.
pub type ReflogEntry = (ObjectId, ObjectId, Text, u64, i32, Text);

pub fn read_ref(
    py: Python<'_>,
    store: &(impl RefStore + Sync),
    algo: HashAlgo,
    name: Text,
) -> PyResult<Option<Value>> {
    let value = py.detach(|| store.read_ref(&name.0)).map_err(to_py_err)?;
    Ok(value.map(|value| Value::new(algo, value)))
}

pub fn list_refs(
    py: Python<'_>,
    store: &(impl RefStore + Sync),
    algo: HashAlgo,
    prefix: Text,
) -> PyResult<RefList> {
    let list = py.detach(|| store.list_refs(&prefix.0));
    let list = list.map_err(to_py_err)?;
    let refs = list.refs.into_iter().map(|found| {
        let peeled = found.peeled.map(|oid| ObjectId { algo, oid });
        (Text(found.name), Value::new(algo, found.value), peeled)
    });
    let problems = list.problems.into_iter();
    let problems = problems.map(|problem| to_py_err(problem).into_value(py).into_any());
    Ok((refs.collect(), problems.collect()))
}

pub fn update_refs(
    py: Python<'_>,
    store: &(impl RefStore + Sync),
    updates: Vec<RefUpdate>,
) -> PyResult<()> {
    let updates: Vec<refs::RefUpdate> = updates.into_iter().map(Into::into).collect();
    py.detach(|| store.update_refs(&updates)).map_err(to_py_err)
}

pub fn read_reflog(
    py: Python<'_>,
    store: &(impl RefStore + Sync),
    algo: HashAlgo,
    name: Text,
) -> PyResult<Option<Vec<ReflogEntry>>> {
    let entries = py.detach(|| store.read_reflog(&name.0));
    let id = |oid| ObjectId { algo, oid };
    let fields = |entry: refs::ReflogEntry| {
        (
            id(entry.old),
            id(entry.new),
            Text(entry.committer),
            entry.time,
            entry.time_zone,
            Text(entry.message),
        )
    };
    let entries = entries.map_err(to_py_err)?;
    Ok(entries.map(|entries| entries.into_iter().map(fields).collect()))
}
