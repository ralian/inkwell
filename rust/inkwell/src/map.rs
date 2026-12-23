//! Memory-mapped files, from libgit2's `src/util/map.h`,
//! `src/util/unix/map.c` and `src/util/win32/map.c`, on the `memmap2`
//! crate.
//!
//! [`Map`] replaces `git_map`, `p_mmap` and `p_munmap`: dropping it unmaps
//! the view and, on Windows, closes the file-mapping handle. [`page_size`]
//! and [`mmap_alignment`] replace `git__page_size` and
//! `git__mmap_alignment`. `plan/map.md` lists the correspondence.
//!
//! # Outside changes to the file
//!
//! A map is a view of the file, not a copy, so its bytes are only as stable
//! as the file. Creating a [`Map`] is `unsafe` because Rust cannot stop
//! anyone else from changing the file, and if it changes:
//!
//! - **Writes** by this process, another process or C code change the bytes
//!   behind the `&[u8]` the map hands out. Rust assumes a shared reference
//!   never changes, so this is undefined behavior, not merely stale data. A
//!   [`Sharing::Private`] map does not protect against this: until a page is
//!   first written to, it can still show the file's changes (Linux does).
//! - **Truncation** makes reading a page past the new end of file fault:
//!   `SIGBUS` on Unix, `EXCEPTION_IN_PAGE_ERROR` on Windows. Either way the
//!   process dies. I/O errors on network or removable drives do the same.
//! - **On Windows**, a live map stops the file from being truncated and
//!   usually from being deleted or renamed over. On Unix the file can still
//!   be deleted; the map keeps the old contents alive.
//!
//! Git's own data files are safe to map: packs, pack indexes, multi-pack
//! indexes, commit-graphs, `packed-refs` and the index are written to a
//! temporary or lock file and renamed into place, never rewritten. Files
//! in the working tree (`diff_file.c` maps them) can be edited by anyone
//! at any time; read those into a `Vec<u8>` instead.
//!
//! ```
//! use std::fs::File;
//! use inkwell::map::{Access, Map, Sharing};
//!
//! let path = std::env::temp_dir().join(format!("inkwell-map-doc-{}", std::process::id()));
//! std::fs::write(&path, b"PACK\0\0\0\x02")?;
//! let file = File::open(&path)?;
//! // SAFETY: nothing writes to or truncates the file while `map` lives.
//! let map = unsafe { Map::new(&file, 0, 4, Access::Read, Sharing::Private)? };
//! assert_eq!(&map[..], b"PACK");
//! drop(map);
//! std::fs::remove_file(&path)?;
//! # Ok::<(), std::io::Error>(())
//! ```

use std::fs::File;
use std::io;
use std::ops::Deref;

use memmap2::{Mmap, MmapMut, MmapOptions};

/// What a [`Map`] may do to the bytes it maps (`GIT_PROT_READ`,
/// `GIT_PROT_WRITE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read only (`GIT_PROT_READ`). The file only needs to be open for
    /// reading.
    Read,
    /// Read and write (`GIT_PROT_WRITE`). The file must be open for reading
    /// and writing.
    ReadWrite,
}

/// Whether writes through a [`Map`] reach the file (`GIT_MAP_SHARED`,
/// `GIT_MAP_PRIVATE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    /// Writes go to the file and are seen by other maps of it
    /// (`GIT_MAP_SHARED`, and `GIT_MAP_FILE`, which libgit2 treats the
    /// same).
    Shared,
    /// Writes go to a copy-on-write copy that only this map sees
    /// (`GIT_MAP_PRIVATE`). This does not stop outside changes to the file
    /// from showing through; see the [module docs](self).
    Private,
}

#[derive(Debug)]
enum View {
    ReadOnly(Mmap),
    Writable(MmapMut),
}

/// A memory-mapped range of a file (`git_map`). Dereferences to the mapped
/// bytes; dropping it unmaps them (`p_munmap`).
///
/// See the [module docs](self) for what happens if the file changes while
/// it is mapped.
#[derive(Debug)]
pub struct Map(View);

impl Map {
    /// Maps `len` bytes of `file` starting at byte `offset` (`p_mmap`).
    ///
    /// Unlike `p_mmap` on Windows, `offset` need not be a multiple of
    /// [`mmap_alignment`]: the map starts at the boundary below it and the
    /// bytes before `offset` are hidden. `Access::ReadWrite` with
    /// `Sharing::Private` is copy-on-write on Windows too, where `p_mmap`
    /// ignored the sharing flag and wrote to the file.
    ///
    /// # Errors
    ///
    /// `InvalidInput` if `len` is 0 (an assertion in `p_mmap`); otherwise
    /// the operating system's error, for example when `file` is not open
    /// for writing and `access` is `Access::ReadWrite`.
    ///
    /// # Safety
    ///
    /// For as long as the returned map lives, nothing may write to or
    /// truncate the mapped range of the file: not this process (through a
    /// `File`, another `Map` or C code), and not another process (another
    /// git, an editor, a sync tool). Writes are undefined behavior and
    /// truncation crashes the process. See the [module docs](self).
    pub unsafe fn new(
        file: &File,
        offset: u64,
        len: usize,
        access: Access,
        sharing: Sharing,
    ) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot map 0 bytes",
            ));
        }
        let mut options = MmapOptions::new();
        options.offset(offset).len(len);
        // SAFETY: the caller promises the mapped range does not change
        // while the map lives.
        let view = unsafe {
            match (access, sharing) {
                (Access::Read, Sharing::Shared) => View::ReadOnly(options.map(file)?),
                (Access::Read, Sharing::Private) => {
                    View::ReadOnly(options.map_copy_read_only(file)?)
                }
                (Access::ReadWrite, Sharing::Shared) => View::Writable(options.map_mut(file)?),
                (Access::ReadWrite, Sharing::Private) => View::Writable(options.map_copy(file)?),
            }
        };
        Ok(Self(view))
    }

    /// The mapped bytes, writable, or `None` if the map was made with
    /// [`Access::Read`].
    ///
    /// With [`Sharing::Shared`], writes reach the file when the operating
    /// system writes the pages back, at the latest when the map is dropped
    /// and the system flushes its cache.
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        match &mut self.0 {
            View::ReadOnly(_) => None,
            View::Writable(view) => Some(view),
        }
    }
}

impl Deref for Map {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.0 {
            View::ReadOnly(view) => view,
            View::Writable(view) => view,
        }
    }
}

/// The size of a virtual-memory page, in bytes (`git__page_size`).
///
/// # Errors
///
/// The operating system's error if it cannot say (Unix `sysconf` failing).
#[cfg(unix)]
pub fn page_size() -> io::Result<usize> {
    // SAFETY: `sysconf` has no preconditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(size).map_err(|_| io::Error::last_os_error())
}

/// The granularity that map offsets are rounded to, in bytes
/// (`git__mmap_alignment`): the page size on Unix.
///
/// # Errors
///
/// As for [`page_size`].
#[cfg(unix)]
pub fn mmap_alignment() -> io::Result<usize> {
    page_size()
}

#[cfg(windows)]
fn system_info() -> windows_sys::Win32::System::SystemInformation::SYSTEM_INFO {
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: `GetSystemInfo` fills in the whole struct and cannot fail.
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemInfo(info.as_mut_ptr());
        info.assume_init()
    }
}

/// The size of a virtual-memory page, in bytes (`git__page_size`).
///
/// # Errors
///
/// Never on Windows; the `Result` matches Unix.
#[cfg(windows)]
pub fn page_size() -> io::Result<usize> {
    Ok(system_info().dwPageSize as usize)
}

/// The granularity that map offsets are rounded to, in bytes
/// (`git__mmap_alignment`): the allocation granularity on Windows,
/// usually 64 KiB.
///
/// # Errors
///
/// Never on Windows; the `Result` matches Unix.
#[cfg(windows)]
pub fn mmap_alignment() -> io::Result<usize> {
    Ok(system_info().dwAllocationGranularity as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::path::PathBuf;

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str, contents: &[u8]) -> Self {
            let path =
                std::env::temp_dir().join(format!("inkwell-map-{}-{}", std::process::id(), name));
            std::fs::write(&path, contents).unwrap();
            Self(path)
        }

        fn open(&self, access: Access) -> File {
            OpenOptions::new()
                .read(true)
                .write(access == Access::ReadWrite)
                .open(&self.0)
                .unwrap()
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn contents() -> Vec<u8> {
        (0..=255).cycle().take(100_000).collect()
    }

    #[test]
    fn sizes_are_powers_of_two() {
        let page = page_size().unwrap();
        let alignment = mmap_alignment().unwrap();
        assert!(page.is_power_of_two());
        assert!(alignment.is_power_of_two());
        assert_eq!(alignment % page, 0);
    }

    #[test]
    fn reads_at_any_offset() {
        let data = contents();
        let temp = TempFile::new("read", &data);
        let file = temp.open(Access::Read);
        [Sharing::Shared, Sharing::Private]
            .into_iter()
            .flat_map(|sharing| [(0, 10), (1, 99_999), (70_001, 3)].map(|range| (sharing, range)))
            .for_each(|(sharing, (offset, len))| {
                // SAFETY: the test owns the file.
                let map = unsafe { Map::new(&file, offset, len, Access::Read, sharing) }.unwrap();
                let start = offset as usize;
                assert_eq!(&map[..], &data[start..start + len]);
            });
    }

    #[test]
    fn read_only_map_is_not_writable() {
        let temp = TempFile::new("read-only", b"abc");
        let file = temp.open(Access::Read);
        // SAFETY: the test owns the file.
        let mut map = unsafe { Map::new(&file, 0, 3, Access::Read, Sharing::Shared) }.unwrap();
        assert!(map.as_mut_slice().is_none());
    }

    #[test]
    fn shared_writes_reach_the_file() {
        let temp = TempFile::new("shared", b"hello world");
        let file = temp.open(Access::ReadWrite);
        // SAFETY: the test owns the file and reads it only after unmapping.
        let mut map = unsafe { Map::new(&file, 6, 5, Access::ReadWrite, Sharing::Shared) }.unwrap();
        map.as_mut_slice().unwrap().copy_from_slice(b"there");
        drop(map);
        assert_eq!(std::fs::read(&temp.0).unwrap(), b"hello there");
    }

    #[test]
    fn private_writes_stay_in_the_map() {
        let temp = TempFile::new("private", b"hello world");
        let file = temp.open(Access::ReadWrite);
        // SAFETY: the test owns the file.
        let mut map =
            unsafe { Map::new(&file, 0, 5, Access::ReadWrite, Sharing::Private) }.unwrap();
        map.as_mut_slice().unwrap().copy_from_slice(b"HELLO");
        assert_eq!(&map[..], b"HELLO");
        drop(map);
        assert_eq!(std::fs::read(&temp.0).unwrap(), b"hello world");
    }

    #[test]
    fn writable_map_needs_a_writable_file() {
        let temp = TempFile::new("needs-write", b"abc");
        let file = temp.open(Access::Read);
        // SAFETY: the test owns the file.
        let map = unsafe { Map::new(&file, 0, 3, Access::ReadWrite, Sharing::Shared) };
        assert!(map.is_err());
    }

    #[test]
    fn empty_map_is_rejected() {
        let temp = TempFile::new("empty", b"abc");
        let file = temp.open(Access::Read);
        // SAFETY: the test owns the file.
        let error = unsafe { Map::new(&file, 0, 0, Access::Read, Sharing::Shared) }.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
