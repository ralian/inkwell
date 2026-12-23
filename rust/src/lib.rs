//! Native (Rust) components of inkwell, exposed to Python as `inkwell._native`.

use pyo3::prelude::*;

mod object_name;
mod odb;
mod refs;
mod repository;

#[pymodule]
mod _native {
    use pyo3::prelude::*;

    #[pymodule_export]
    use crate::object_name::{
        AmbiguousNameError, Candidate, Expect, NoTrackingError, ObjectNameError, PathNotFoundError,
        SymlinkError, approxidate, tag_ref,
    };
    #[pymodule_export]
    use crate::odb::{FileStore, HashAlgo, ObjectId, ObjectType, hash_object};
    #[pymodule_export]
    use crate::refs::{
        BrokenRefError, Change, Expected, FileRefStore, InvalidRefError, LogRefs, RefChangedError,
        RefConflictError, RefError, RefLockedError,
    };
    #[pymodule_export]
    use crate::repository::Repository;

    /// Version of the native extension crate.
    #[pymodule_export]
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// Placeholder: returns its argument unchanged. Replace with real functions.
    #[pyfunction]
    fn echo(s: String) -> String {
        s
    }
}
