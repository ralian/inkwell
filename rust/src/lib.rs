//! Native (Rust) components of inkwell, exposed to Python as `inkwell._native`.

use pyo3::prelude::*;

mod odb;

#[pymodule]
mod _native {
    use pyo3::prelude::*;

    #[pymodule_export]
    use crate::odb::{FileStore, HashAlgo, ObjectId, ObjectType, hash_object};

    /// Version of the native extension crate.
    #[pymodule_export]
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// Placeholder: returns its argument unchanged. Replace with real functions.
    #[pyfunction]
    fn echo(s: String) -> String {
        s
    }
}
