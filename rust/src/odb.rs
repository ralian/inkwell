//! `inkwell::odb` for Python, with the types from `inkwell::hash` that it
//! needs. `inkwell/odb.py` re-exports it and defines the `ObjectStore` base
//! class, and `FileObjectStore`, which wraps [`FileStore`]. The methods of all
//! native object stores are the functions at the end.

use std::io;
use std::path::PathBuf;

use inkwell::odb::ObjectStore;
use inkwell::{hash, hex_ll, odb};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyType};

use crate::object_name;

/// A hash algorithm that a repository can use.
#[pyclass(
    module = "inkwell.odb",
    eq,
    frozen,
    hash,
    from_py_object,
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgo {
    /// SHA-1, with 20-byte object IDs.
    Sha1,
    /// SHA-256, with 32-byte object IDs.
    Sha256,
}

impl From<HashAlgo> for hash::HashAlgo {
    fn from(algo: HashAlgo) -> Self {
        match algo {
            HashAlgo::Sha1 => Self::Sha1,
            HashAlgo::Sha256 => Self::Sha256,
        }
    }
}

#[pymethods]
impl HashAlgo {
    /// The name git uses in its configuration: ``"sha1"`` or ``"sha256"``.
    #[getter]
    fn name(&self) -> &'static str {
        hash::HashAlgo::from(*self).name()
    }

    /// The size of an object ID in bytes.
    #[getter]
    fn raw_size(&self) -> usize {
        hash::HashAlgo::from(*self).rawsz()
    }

    /// The size of an object ID in hex digits.
    #[getter]
    fn hex_size(&self) -> usize {
        hash::HashAlgo::from(*self).hexsz()
    }
}

/// The type of a git object.
#[pyclass(
    module = "inkwell.odb",
    eq,
    frozen,
    hash,
    from_py_object,
    rename_all = "SCREAMING_SNAKE_CASE"
)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectType {
    /// A commit.
    Commit,
    /// A tree: the contents of one directory.
    Tree,
    /// A blob: the contents of one file.
    Blob,
    /// An annotated tag.
    Tag,
}

impl From<ObjectType> for odb::ObjectType {
    fn from(kind: ObjectType) -> Self {
        match kind {
            ObjectType::Commit => Self::Commit,
            ObjectType::Tree => Self::Tree,
            ObjectType::Blob => Self::Blob,
            ObjectType::Tag => Self::Tag,
        }
    }
}

impl From<odb::ObjectType> for ObjectType {
    fn from(kind: odb::ObjectType) -> Self {
        match kind {
            odb::ObjectType::Commit => Self::Commit,
            odb::ObjectType::Tree => Self::Tree,
            odb::ObjectType::Blob => Self::Blob,
            odb::ObjectType::Tag => Self::Tag,
        }
    }
}

#[pymethods]
impl ObjectType {
    /// The name used in object headers, such as ``"blob"``.
    #[getter]
    fn name(&self) -> &'static str {
        odb::ObjectType::from(*self).name()
    }
}

/// The ID of a git object. Immutable and hashable; ``str()`` gives the hex
/// form and ``bytes()`` the raw form.
///
/// Args:
///     algo: The hash algorithm of the ID.
///     raw: The raw ID, exactly ``algo.raw_size`` bytes.
///
/// Raises:
///     ValueError: If ``raw`` has the wrong length.
#[pyclass(module = "inkwell.odb", eq, frozen, hash, from_py_object)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ObjectId {
    pub algo: HashAlgo,
    pub oid: hash::ObjectId,
}

#[pymethods]
impl ObjectId {
    #[new]
    fn new(algo: HashAlgo, raw: &[u8]) -> PyResult<Self> {
        let expected = algo.raw_size();
        Some(raw)
            .filter(|raw| raw.len() == expected)
            .and_then(|raw| hash::ObjectId::from_raw(algo.into(), raw))
            .map(|oid| Self { algo, oid })
            .ok_or_else(|| {
                PyValueError::new_err(format!(
                    "a {} object ID has {expected} bytes, not {}",
                    algo.name(),
                    raw.len()
                ))
            })
    }

    /// Parse the hex form of an object ID.
    ///
    /// Args:
    ///     algo: The hash algorithm of the ID.
    ///     text: Exactly ``algo.hex_size`` hex digits, in either case.
    ///
    /// Returns:
    ///     The object ID.
    ///
    /// Raises:
    ///     ValueError: If ``text`` has the wrong length or other characters.
    #[classmethod]
    fn from_hex(_cls: &Bound<'_, PyType>, algo: HashAlgo, text: &str) -> PyResult<Self> {
        let mut raw = vec![0; algo.raw_size()];
        Some(text)
            .filter(|text| text.len() == algo.hex_size())
            .and_then(|text| hex_ll::hex_to_bytes(&mut raw, text.as_bytes()))
            .ok_or_else(|| {
                PyValueError::new_err(format!("not a {} object ID: {text:?}", algo.name()))
            })?;
        Self::new(algo, &raw)
    }

    /// The hash algorithm of the ID.
    #[getter]
    fn algo(&self) -> HashAlgo {
        self.algo
    }

    /// Whether every byte is zero, which git uses for "no object".
    #[getter]
    fn is_null(&self) -> bool {
        self.oid.is_null()
    }

    fn __bytes__(&self) -> &[u8] {
        self.oid.as_bytes()
    }

    fn __str__(&self) -> String {
        self.oid.to_string()
    }

    fn __repr__(&self) -> String {
        format!("<ObjectId {} {}>", self.algo.name(), self.oid)
    }
}

/// Compute the ID of an object without storing it.
///
/// SHA-1 here does not detect collision attacks, unlike git's.
///
/// Args:
///     algo: The repository's hash algorithm.
///     kind: The object's type.
///     data: The object's contents, without the header.
///
/// Returns:
///     The ID git gives the object.
#[pyfunction]
pub fn hash_object(py: Python<'_>, algo: HashAlgo, kind: ObjectType, data: &[u8]) -> ObjectId {
    let oid = py.detach(|| odb::hash_object(algo.into(), kind.into(), data));
    ObjectId { algo, oid }
}

/// The store behind ``inkwell.odb.FileObjectStore``, which documents it.
///
/// Args:
///     objects_dir: The object directory.
///     algo: The repository's hash algorithm.
#[pyclass(module = "inkwell._native", frozen)]
pub struct FileStore {
    algo: HashAlgo,
    store: odb::FileStore,
}

#[pymethods]
impl FileStore {
    #[new]
    fn new(py: Python<'_>, objects_dir: PathBuf, algo: HashAlgo) -> io::Result<Self> {
        let store = py.detach(|| odb::FileStore::open(&objects_dir, algo.into()))?;
        Ok(Self { algo, store })
    }

    #[getter]
    fn objects_dir(&self) -> PathBuf {
        self.store.objects_dir().to_owned()
    }

    #[getter]
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    fn has_object(&self, py: Python<'_>, oid: &ObjectId) -> PyResult<bool> {
        has_object(py, &self.store, self.algo, oid)
    }

    fn read_object<'py>(&self, py: Python<'py>, oid: &ObjectId) -> PyResult<Option<Object<'py>>> {
        read_object(py, &self.store, self.algo, oid)
    }

    fn write_object(&self, py: Python<'_>, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        write_object(py, &self.store, self.algo, kind, data)
    }

    fn object_type(&self, py: Python<'_>, oid: &ObjectId) -> PyResult<Option<ObjectType>> {
        object_type(py, &self.store, self.algo, oid)
    }

    fn find_prefix(&self, py: Python<'_>, prefix: &str) -> PyResult<Vec<ObjectId>> {
        find_prefix(py, &self.store, self.algo, prefix)
    }
}

pub type Object<'py> = (ObjectType, Bound<'py, PyBytes>);

pub fn check_algo(algo: HashAlgo, oid: &ObjectId) -> PyResult<()> {
    if oid.algo == algo {
        return Ok(());
    }
    Err(PyValueError::new_err(format!(
        "a {} object ID in a {} object store",
        oid.algo.name(),
        algo.name()
    )))
}

pub fn has_object(
    py: Python<'_>,
    store: &(impl ObjectStore + Sync),
    algo: HashAlgo,
    oid: &ObjectId,
) -> PyResult<bool> {
    check_algo(algo, oid)?;
    Ok(py.detach(|| store.has_object(&oid.oid))?)
}

pub fn read_object<'py>(
    py: Python<'py>,
    store: &(impl ObjectStore + Sync),
    algo: HashAlgo,
    oid: &ObjectId,
) -> PyResult<Option<Object<'py>>> {
    check_algo(algo, oid)?;
    let object = py.detach(|| store.read_object(&oid.oid))?;
    Ok(object.map(|(kind, data)| (kind.into(), PyBytes::new(py, &data))))
}

pub fn object_type(
    py: Python<'_>,
    store: &(impl ObjectStore + Sync),
    algo: HashAlgo,
    oid: &ObjectId,
) -> PyResult<Option<ObjectType>> {
    check_algo(algo, oid)?;
    let kind = py.detach(|| store.object_type(&oid.oid))?;
    Ok(kind.map(Into::into))
}

pub fn find_prefix(
    py: Python<'_>,
    store: &(impl ObjectStore + Sync),
    algo: HashAlgo,
    digits: &str,
) -> PyResult<Vec<ObjectId>> {
    let prefix = object_name::prefix(algo, digits)?;
    let oids = py.detach(|| store.find_prefix(&prefix))?;
    Ok(oids.into_iter().map(|oid| ObjectId { algo, oid }).collect())
}

pub fn write_object(
    py: Python<'_>,
    store: &(impl ObjectStore + Sync),
    algo: HashAlgo,
    kind: ObjectType,
    data: &[u8],
) -> io::Result<ObjectId> {
    let oid = py.detach(|| store.write_object(kind.into(), data))?;
    Ok(ObjectId { algo, oid })
}
