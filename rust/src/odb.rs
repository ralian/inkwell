//! `inkwell::odb` for Python, with the types from `inkwell::hash` that it
//! needs. `inkwell/odb.py` re-exports all of it and defines the
//! `ObjectStore` base class.

use inkwell::{hash, hex_ll, odb};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyType;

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
#[pyclass(module = "inkwell.odb", eq, frozen, hash)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ObjectId {
    algo: HashAlgo,
    oid: hash::ObjectId,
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
