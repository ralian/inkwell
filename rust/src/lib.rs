//! Native (Rust) components of Pyre, exposed to Python as `inkwell._native`.

use pyo3::prelude::*;

#[pymodule]
mod _native {
    use pyo3::prelude::*;

    /// Version of the native extension crate.
    #[pymodule_export]
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// Placeholder: returns its argument unchanged. Replace with real functions.
    #[pyfunction]
    fn echo(s: String) -> String {
        s
    }
}
