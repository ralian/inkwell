//! `inkwell::object_name` and `inkwell::date` for Python.
//! `inkwell/object_name.py` defines the values that are returned, and
//! `inkwell/repository.py` wraps the methods, which are functions here.

use inkwell::object_name::{self, BranchKinds, NameError, NameSettings, Names, ResolveOptions};
use inkwell::odb::OidPrefix;
use inkwell::{date, repository};
use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyValueError};
use pyo3::prelude::*;

use crate::odb::{HashAlgo, ObjectId, ObjectType};
use crate::refs::{self, InvalidRefError, Text};

create_exception!(
    inkwell.object_name,
    ObjectNameError,
    PyException,
    "A name does not lead to an object. File system errors are :class:`OSError` instead."
);
create_exception!(
    inkwell.object_name,
    AmbiguousNameError,
    ObjectNameError,
    "A short ID can mean several objects, which are in ``candidates``, a list of :class:`Candidate`."
);
create_exception!(
    inkwell.object_name,
    PathNotFoundError,
    ObjectNameError,
    "A tree or the index does not have a path. ``suggestion`` is the name that was probably meant, or ``None``."
);
create_exception!(
    inkwell.object_name,
    SymlinkError,
    ObjectNameError,
    "A symbolic link cannot be followed. ``target`` is where it leads if that is outside the tree, or ``None``."
);
create_exception!(
    inkwell.object_name,
    NoTrackingError,
    ObjectNameError,
    "A branch has no upstream branch, or it is not clear where it is pushed to."
);

/// What kind of object is expected. It only helps to choose between objects
/// whose IDs start alike; the result can be of another type.
#[pyclass(
    module = "inkwell.object_name",
    eq,
    frozen,
    hash,
    from_py_object,
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Expect {
    /// A commit.
    Commit,
    /// A commit, or a tag of one.
    Committish,
    /// A tree.
    Tree,
    /// A tree or a commit, or a tag of one.
    Treeish,
    /// A blob.
    Blob,
}

impl From<Expect> for object_name::Expect {
    fn from(expect: Expect) -> Self {
        match expect {
            Expect::Commit => Self::Commit,
            Expect::Committish => Self::Committish,
            Expect::Tree => Self::Tree,
            Expect::Treeish => Self::Treeish,
            Expect::Blob => Self::Blob,
        }
    }
}

/// An object that a short ID could mean.
#[pyclass(module = "inkwell.object_name", frozen)]
pub struct Candidate {
    /// The object.
    #[pyo3(get)]
    oid: ObjectId,
    /// Its type, or ``None`` if it cannot be read.
    #[pyo3(get)]
    kind: Option<ObjectType>,
    description: Vec<u8>,
}

#[pymethods]
impl Candidate {
    /// The line that git shows for it, such as
    /// ``1a2b3c4 commit 2008-02-14 - Subject``.
    #[getter]
    fn description(&self) -> Text {
        Text(self.description.clone())
    }

    fn __repr__(&self) -> String {
        format!("<Candidate {}>", self.description.escape_ascii())
    }
}

/// Make the Python exception for a name that could not be resolved.
fn to_py_err(py: Python<'_>, algo: HashAlgo, error: NameError) -> PyErr {
    let message = error.to_string();
    let with = |error: PyErr, name: &str, value: PyResult<Bound<'_, PyAny>>| {
        let set = value.and_then(|value| error.value(py).setattr(name, value));
        set.err().unwrap_or(error)
    };
    match error {
        NameError::Ambiguous { candidates, .. } => {
            let candidates = candidates.into_iter().map(|candidate| Candidate {
                oid: ObjectId {
                    algo,
                    oid: candidate.oid,
                },
                kind: candidate.kind.map(Into::into),
                description: candidate.description,
            });
            let candidates: PyResult<Vec<_>> = candidates.map(|c| Py::new(py, c)).collect();
            let candidates = candidates.and_then(|list| list.into_pyobject(py));
            with(
                AmbiguousNameError::new_err(message),
                "candidates",
                candidates,
            )
        }
        NameError::NoPath { suggestion, .. } => {
            let suggestion = suggestion.map(Text).into_pyobject(py);
            with(
                PathNotFoundError::new_err(message),
                "suggestion",
                suggestion,
            )
        }
        NameError::SymlinkLeavesTree { target, .. } => {
            let target = Text(target).into_pyobject(py);
            with(SymlinkError::new_err(message), "target", target)
        }
        NameError::DanglingSymlink { .. }
        | NameError::SymlinkLoop { .. }
        | NameError::NotDirectory { .. } => {
            let target = Ok(py.None().into_bound(py));
            with(SymlinkError::new_err(message), "target", target)
        }
        NameError::NoTracking { .. } => NoTrackingError::new_err(message),
        NameError::InvalidRefName { .. } => InvalidRefError::new_err(message),
        NameError::Ref(error) => refs::to_py_err(error),
        NameError::Io(error) => error.into(),
        _ => ObjectNameError::new_err(message),
    }
}

/// The keyword arguments of ``Repository.resolve_name``.
#[derive(FromPyObject)]
pub struct Options {
    expect: Option<Expect>,
    follow_symlinks: bool,
    require_path: bool,
    within_reflog: bool,
    prefix: Option<Text>,
    now: Option<u64>,
}

impl From<Options> for ResolveOptions {
    fn from(options: Options) -> Self {
        Self {
            expect: options.expect.map(Into::into),
            follow_symlinks: options.follow_symlinks,
            require_path: options.require_path,
            within_reflog: options.within_reflog,
            prefix: options.prefix.map(|prefix| prefix.0),
            now: options.now,
        }
    }
}

/// The fields of `inkwell.object_name.ResolvedName`, in order.
pub type Resolved = (ObjectId, Option<u32>, Option<Text>, Vec<Text>);

/// The fields of `inkwell.object_name.RefMatch`, in order.
pub type RefMatch = (Text, Text, ObjectId);

/// The settings that names depend on, from the repository's configuration.
pub fn settings(algo: HashAlgo, config: Vec<(Text, Option<Text>)>) -> PyResult<NameSettings> {
    let entries = config.into_iter();
    let entries: Vec<_> = entries
        .map(|(key, value)| (key.0, value.map(|value| value.0)))
        .collect();
    let settings = NameSettings::from_config(algo.into(), &entries);
    settings.map_err(|error| PyValueError::new_err(error.to_string()))
}

type Repo = repository::Repository;
type NativeNames<'a> = Names<'a, inkwell::odb::FileStore, inkwell::refs::FileRefStore>;

/// A repository with the settings for its names.
pub struct NameContext<'a> {
    pub repo: &'a Repo,
    pub settings: &'a NameSettings,
    pub algo: HashAlgo,
}

impl NameContext<'_> {
    /// Call `f` without the GIL, and translate its error.
    fn run<T: Send>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut NativeNames<'_>) -> Result<T, NameError> + Send,
    ) -> PyResult<T> {
        let (repo, settings) = (self.repo, self.settings);
        let result = py.detach(|| f(&mut Names::new(repo, settings)));
        result.map_err(|error| to_py_err(py, self.algo, error))
    }

    fn id(&self, oid: inkwell::hash::ObjectId) -> ObjectId {
        let algo = self.algo;
        ObjectId { algo, oid }
    }

    pub fn resolve(&self, py: Python<'_>, name: &Text, options: Options) -> PyResult<Resolved> {
        let options = options.into();
        let (found, warnings) = self.run(py, |names| {
            let found = names.resolve(&name.0, &options)?;
            let warnings = names.warnings.iter().map(ToString::to_string);
            Ok((found, warnings.map(String::into_bytes).collect::<Vec<_>>()))
        })?;
        let warnings = warnings.into_iter().map(Text).collect();
        Ok((
            self.id(found.oid),
            found.mode,
            found.path.map(Text),
            warnings,
        ))
    }

    pub fn resolve_merge_base(
        &self,
        py: Python<'_>,
        name: &Text,
        options: Options,
    ) -> PyResult<ObjectId> {
        let options = options.into();
        let oid = self.run(py, |names| names.resolve_merge_base(&name.0, &options))?;
        Ok(self.id(oid))
    }

    pub fn merge_bases(
        &self,
        py: Python<'_>,
        one: &ObjectId,
        two: &ObjectId,
    ) -> PyResult<Vec<ObjectId>> {
        let bases = self.run(py, |names| names.merge_bases(&one.oid, &two.oid))?;
        Ok(bases.into_iter().map(|oid| self.id(oid)).collect())
    }

    pub fn peel(
        &self,
        py: Python<'_>,
        oid: &ObjectId,
        kind: Option<ObjectType>,
    ) -> PyResult<ObjectId> {
        let kind = kind.map(Into::into);
        let oid = self.run(py, |names| names.peel(&oid.oid, kind))?;
        Ok(self.id(oid))
    }

    pub fn abbreviate(
        &self,
        py: Python<'_>,
        oid: &ObjectId,
        min_length: Option<usize>,
    ) -> PyResult<String> {
        self.run(py, |names| names.abbreviate(&oid.oid, min_length))
    }

    /// What the start of the name stands for, and the rest of it.
    pub fn interpret_branch_name(
        &self,
        py: Python<'_>,
        name: &Text,
        kinds: (bool, bool, bool, bool),
    ) -> PyResult<Option<(Text, Text)>> {
        let (local, remote, head, other) = kinds;
        let kinds = BranchKinds {
            local,
            remote,
            head,
            other,
        };
        let found = self.run(py, |names| names.interpret_branch_name(&name.0, kinds))?;
        Ok(found.map(|start| (Text(start.name), Text(name.0[start.used..].to_vec()))))
    }

    /// Expand a short name to the refs it can mean, or those with a reflog.
    pub fn expand(&self, py: Python<'_>, name: &Text, logs: bool) -> PyResult<Vec<RefMatch>> {
        let found = self.run(py, |names| {
            if logs {
                names.dwim_log(&name.0)
            } else {
                names.dwim_ref(&name.0)
            }
        })?;
        let found = found.into_iter();
        Ok(found
            .map(|found| (Text(found.name), Text(found.target), self.id(found.oid)))
            .collect())
    }

    pub fn shorten_ref(&self, py: Python<'_>, name: &Text, strict: bool) -> PyResult<Text> {
        self.run(py, |names| names.shorten_ref(&name.0, strict))
            .map(Text)
    }

    pub fn upstream(&self, py: Python<'_>, branch: &Text) -> PyResult<Text> {
        self.run(py, |names| names.upstream(&branch.0)).map(Text)
    }

    pub fn push_target(&self, py: Python<'_>, branch: &Text) -> PyResult<Text> {
        self.run(py, |names| names.push_target(&branch.0)).map(Text)
    }

    pub fn branch_ref(&self, py: Python<'_>, name: &Text) -> PyResult<Text> {
        self.run(py, |names| names.branch_ref(&name.0)).map(Text)
    }
}

/// Read the first digits of an ID.
pub fn prefix(algo: HashAlgo, digits: &str) -> PyResult<OidPrefix> {
    OidPrefix::parse(algo.into(), digits.as_bytes())
        .ok_or_else(|| PyValueError::new_err(format!("not the start of an object ID: {digits:?}")))
}

/// Get the full name of a tag to create or use.
///
/// Args:
///     name: The short name.
///
/// Returns:
///     The name with ``refs/tags/`` before it.
///
/// Raises:
///     InvalidRefError: If no tag may have the name.
#[pyfunction]
pub fn tag_ref(name: Text) -> PyResult<Text> {
    let full = object_name::tag_ref(&name.0);
    full.map(Text)
        .map_err(|error| InvalidRefError::new_err(error.to_string()))
}

/// Read a date as people write it, such as ``yesterday``, ``3.days.ago`` or
/// ``2008-02-14 20:30``.
///
/// Args:
///     text: The date. Words that git does not know are ignored. Without a
///         time zone, it is in the local one, or in UTC on Windows.
///     now: The current time in seconds since the epoch, or ``None`` to ask
///         the system.
///
/// Returns:
///     The time in seconds since the epoch, or ``None`` if nothing in the
///     text is part of a date.
#[pyfunction]
#[pyo3(signature = (text, now=None))]
pub fn approxidate(text: Text, now: Option<u64>) -> Option<u64> {
    date::approxidate(&text.0, now)
}
