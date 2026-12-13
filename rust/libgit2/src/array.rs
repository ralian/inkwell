//! Generic growable array. Mirrors `src/util/array.h`.

/// `git_array_t(T)`: the anonymous struct `{ T *ptr; size_t size, asize; }`
/// that the C macro declares for each element type.
#[repr(C)]
#[derive(Debug)]
pub struct GitArray<T> {
    pub ptr: *mut T,
    /// Number of elements in use.
    pub size: usize,
    /// Number of elements allocated.
    pub asize: usize,
}
