//! Buffered writes that hash what they write and can end the stream with
//! that hash, from git's `csum-file.c` and `csum-file.h`.
//!
//! The index, packs, pack indexes, the multi-pack index, the commit-graph
//! and bitmaps are all written through a [`HashFile`]: every byte is hashed
//! as it goes out, and [`HashFile::finalize`] can append the hash as a
//! trailer. [`checksum_valid`] checks such a trailer when the file is read
//! back. A check-mode [`HashFile`] ([`HashFile::check`]) writes nothing and
//! compares every byte with an existing file instead.
//!
//! A [`HashFile`] owns its sink and gives it back from
//! [`HashFile::finalize`]. Git's `CSUM_CLOSE` and `CSUM_FSYNC` are then the
//! caller's: sync and close the returned file. Dropping a [`HashFile`]
//! without finalizing it is `free_hashfile`: bytes still buffered are lost.
//!
//! With the `sync` feature (the default) the methods block and the sink is
//! a [`std::io::Write`]. With `async` instead they are `async fn`s and the
//! sink is a [`tokio::io::AsyncWrite`]; each flush waits until the sink
//! has handed the bytes to the operating system, as git's
//! `write_in_full` does.

use std::io;
use std::path::Path;

use crate::hash::{HashAlgo, HashCtx, ObjectId};
use crate::tempfile::File;

pub use sink::{NullSink, Sink};

/// `DEFAULT_IO_BUFFER_SIZE`: buffer size when none is given.
pub const DEFAULT_IO_BUFFER_SIZE: usize = 128 * 1024;

/// `struct hashfd_options`, without the progress meter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HashFileOptions {
    /// `buffer_len`: bytes collected before a write; `0` means
    /// [`DEFAULT_IO_BUFFER_SIZE`].
    pub buffer_len: usize,
    /// `skip_hash`: hash nothing, so the trailer is all zeros. Git sets it
    /// for `index.skipHash`.
    pub skip_hash: bool,
}

/// What [`HashFile::finalize`] does with the hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trailer {
    /// `CSUM_HASH_IN_STREAM`: write it after the data.
    Write,
    /// Only return it.
    Omit,
}

/// `struct hashfile_checkpoint`: a point a [`HashFile`] can be truncated
/// back to with [`HashFile::truncate`].
#[derive(Clone, Debug)]
pub struct Checkpoint {
    offset: u64,
    ctx: HashCtx,
}

impl Checkpoint {
    /// `offset`: bytes written to the sink when the checkpoint was taken.
    pub fn offset(&self) -> u64 {
        self.offset
    }
}

/// `struct hashfile`: a buffered sink that hashes everything written to it.
///
/// After any method returns an error the contents of the sink and the
/// running hash are unspecified, as git would have died there: drop the
/// `HashFile`.
#[derive(Debug)]
pub struct HashFile<W> {
    sink: W,
    name: String,
    ctx: HashCtx,
    skip_hash: bool,
    buffer: Box<[u8]>,
    offset: usize,
    total: u64,
    crc32: Option<u32>,
    check: Option<Check>,
}

#[derive(Debug)]
struct Check {
    file: File,
    buffer: Box<[u8]>,
}

#[maybe_async::maybe_async]
impl<W: Sink> HashFile<W> {
    /// `hashfd`: hash with `algo` and write to `sink`, with the default
    /// options.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `sink`: where the bytes go, usually the file being written.
    /// * `name`: the file's name, for error messages.
    pub fn new(algo: HashAlgo, sink: W, name: impl Into<String>) -> Self {
        Self::with_options(algo, sink, name, &HashFileOptions::default())
    }

    /// `hashfd_ext`: like [`HashFile::new`], with `options`.
    pub fn with_options(
        algo: HashAlgo,
        sink: W,
        name: impl Into<String>,
        options: &HashFileOptions,
    ) -> Self {
        let buffer_len = match options.buffer_len {
            0 => DEFAULT_IO_BUFFER_SIZE,
            len => len,
        };
        Self {
            sink,
            name: name.into(),
            ctx: HashCtx::new(algo),
            skip_hash: options.skip_hash,
            buffer: vec![0; buffer_len].into_boxed_slice(),
            offset: 0,
            total: 0,
            crc32: None,
            check: None,
        }
    }

    /// The hash algorithm.
    pub fn algo(&self) -> HashAlgo {
        self.ctx.algo()
    }

    /// The name given for error messages.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `hashfile_total`: bytes written so far, including those still
    /// buffered.
    pub fn total(&self) -> u64 {
        self.total + self.offset as u64
    }

    /// `hashwrite`: hash `buf` and write it, through the buffer.
    ///
    /// A chunk as long as the whole buffer is hashed and written straight
    /// from `buf`, without copying.
    pub async fn write(&mut self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let left = self.buffer.len() - self.offset;
            let (chunk, rest) = buf.split_at(buf.len().min(left));
            if let Some(crc) = &mut self.crc32 {
                *crc = zlib_rs::crc32::crc32(*crc, chunk);
            }
            if chunk.len() == self.buffer.len() {
                if !self.skip_hash {
                    self.ctx.update(chunk);
                }
                self.flush_bytes(chunk).await?;
            } else {
                self.buffer[self.offset..self.offset + chunk.len()].copy_from_slice(chunk);
                self.offset += chunk.len();
                if self.offset == self.buffer.len() {
                    self.flush().await?;
                }
            }
            buf = rest;
        }
        Ok(())
    }

    /// `hashwrite_u8`.
    pub async fn write_u8(&mut self, value: u8) -> io::Result<()> {
        self.write(&[value]).await
    }

    /// `hashwrite_be32`: `value` in network byte order.
    pub async fn write_be32(&mut self, value: u32) -> io::Result<()> {
        self.write(&value.to_be_bytes()).await
    }

    /// `hashwrite_be64`: `value` in network byte order.
    pub async fn write_be64(&mut self, value: u64) -> io::Result<()> {
        self.write(&value.to_be_bytes()).await
    }

    /// `hashflush`: hash and write out whatever is buffered.
    pub async fn flush(&mut self) -> io::Result<()> {
        if self.offset == 0 {
            return Ok(());
        }
        let buffer = std::mem::take(&mut self.buffer);
        let pending = &buffer[..self.offset];
        if !self.skip_hash {
            self.ctx.update(pending);
        }
        let flushed = self.flush_bytes(pending).await;
        self.buffer = buffer;
        flushed?;
        self.offset = 0;
        Ok(())
    }

    /// `crc32_begin`: start a CRC-32 of the bytes written from here on.
    pub fn crc32_begin(&mut self) {
        self.crc32 = Some(0);
    }

    /// `crc32_end`: the CRC-32 since [`HashFile::crc32_begin`], and stop
    /// computing it. `0` if it was not begun.
    pub fn crc32_end(&mut self) -> u32 {
        self.crc32.take().unwrap_or(0)
    }

    /// `hashfile_checkpoint`: flush, then record the current length and
    /// hash so that [`HashFile::truncate`] can return to them.
    ///
    /// `hashfile_checkpoint_init` and `hashfile_checkpoint_release` are
    /// not needed: the [`Checkpoint`] is made here and dropped normally.
    pub async fn checkpoint(&mut self) -> io::Result<Checkpoint> {
        self.flush().await?;
        Ok(Checkpoint {
            offset: self.total,
            ctx: self.ctx.clone(),
        })
    }

    /// `finalize_hashfile`: flush, finish the hash, and give back the sink.
    ///
    /// * `trailer`: whether to write the hash after the data
    ///   (`CSUM_HASH_IN_STREAM`).
    ///
    /// Returns the hash, all zeros with
    /// [`HashFileOptions::skip_hash`], and the sink. For `CSUM_FSYNC` and
    /// `CSUM_CLOSE`, sync and close the sink afterwards. In check mode it
    /// also fails if the checked file is longer than what was written.
    pub async fn finalize(mut self, trailer: Trailer) -> io::Result<(ObjectId, W)> {
        self.flush().await?;
        let algo = self.algo();
        let hash = if self.skip_hash {
            algo.null_oid()
        } else {
            std::mem::replace(&mut self.ctx, HashCtx::new(algo)).finalize()
        };
        if trailer == Trailer::Write {
            self.flush_bytes(hash.as_bytes()).await?;
        }
        if let Some(mut check) = self.check.take() {
            let mut tail = [0; 1];
            let read = sink::read_full(&mut check.file, &mut tail)
                .await
                .map_err(|e| {
                    annotate(
                        e,
                        &format!("{}: error when reading the tail of sha1 file", self.name),
                    )
                })?;
            if read != 0 {
                return Err(invalid(format!(
                    "{}: sha1 file has trailing garbage",
                    self.name
                )));
            }
            sink::close(check.file)
                .await
                .map_err(|e| annotate(e, &format!("{}: sha1 file error on close", self.name)))?;
        }
        Ok((hash, self.sink))
    }

    /// git's static `flush`: check `bytes` in check mode, write them, and
    /// count them.
    async fn flush_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(check) = &mut self.check {
            check.verify(bytes, &self.name).await?;
        }
        sink::write_all(&mut self.sink, bytes).await.map_err(|e| {
            let msg = if e.kind() == io::ErrorKind::StorageFull {
                format!("sha1 file '{}' write error. Out of diskspace", self.name)
            } else {
                format!("sha1 file '{}' write error", self.name)
            };
            annotate(e, &msg)
        })?;
        self.total += bytes.len() as u64;
        Ok(())
    }
}

#[maybe_async::maybe_async]
impl HashFile<File> {
    /// `hashfile_truncate`: cut the file back to `checkpoint` and restore
    /// the hash from then, so writing can go on from there.
    ///
    /// Bytes buffered since the checkpoint are dropped.
    pub async fn truncate(&mut self, checkpoint: &Checkpoint) -> io::Result<()> {
        sink::truncate(&mut self.sink, checkpoint.offset).await?;
        self.total = checkpoint.offset;
        self.ctx = checkpoint.ctx.clone();
        self.offset = 0;
        Ok(())
    }
}

#[maybe_async::maybe_async]
impl HashFile<NullSink> {
    /// `hashfd_check`: a `HashFile` that writes nothing and fails as soon
    /// as a byte differs from the file at `path`.
    ///
    /// * `algo`: the hash algorithm.
    /// * `path`: the existing file to compare with; also its name in
    ///   error messages.
    ///
    /// Finalizing fails if the file has bytes beyond those written.
    pub async fn check(algo: HashAlgo, path: &Path) -> io::Result<Self> {
        let file = sink::open_read(path).await?;
        let mut hashfile = Self::new(algo, sink::null_sink(), path.display().to_string());
        let buffer = vec![0; hashfile.buffer.len()].into_boxed_slice();
        hashfile.check = Some(Check { file, buffer });
        Ok(hashfile)
    }
}

#[maybe_async::maybe_async]
impl Check {
    /// `verify_buffer_or_die`: read as many bytes as `expected` from the
    /// checked file and compare.
    async fn verify(&mut self, expected: &[u8], name: &str) -> io::Result<()> {
        for chunk in expected.chunks(self.buffer.len()) {
            let got = &mut self.buffer[..chunk.len()];
            let read = sink::read_full(&mut self.file, got)
                .await
                .map_err(|e| annotate(e, &format!("{name}: sha1 file read error")))?;
            if read != chunk.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("{name}: sha1 file truncated"),
                ));
            }
            if got != chunk {
                return Err(invalid(format!("sha1 file '{name}' validation error")));
            }
        }
        Ok(())
    }
}

/// `hashfile_checksum_valid`: whether `data` ends in the `algo` hash of
/// the bytes before it.
///
/// `None` if it does not, or if `data` is shorter than a hash.
pub fn checksum_valid(algo: HashAlgo, data: &[u8]) -> Option<()> {
    let (body, trailer) = data.split_at_checked(data.len().checked_sub(algo.rawsz())?)?;
    let mut ctx = HashCtx::new(algo);
    ctx.update(body);
    (ctx.finalize().as_bytes() == trailer).then_some(())
}

/// `die_errno`'s message: `msg: <error>`, keeping the error's kind.
fn annotate(err: io::Error, msg: &str) -> io::Error {
    io::Error::new(err.kind(), format!("{msg}: {err}"))
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// The I/O calls, blocking or on tokio, behind one set of names so that
/// the `maybe_async` code above is written once.
#[cfg(feature = "sync")]
mod sink {
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::path::Path;

    use crate::tempfile::File;

    /// What a [`super::HashFile`] writes to: any [`std::io::Write`].
    pub trait Sink: Write {}

    impl<T: Write + ?Sized> Sink for T {}

    /// The sink of a check-mode [`super::HashFile`].
    pub type NullSink = io::Sink;

    pub fn null_sink() -> NullSink {
        io::sink()
    }

    pub fn write_all<W: Sink + ?Sized>(sink: &mut W, bytes: &[u8]) -> io::Result<()> {
        sink.write_all(bytes)
    }

    /// `read_in_full`: read until `buf` is full or the file ends.
    pub fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match file.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }

    pub fn open_read(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    pub fn close(file: File) -> io::Result<()> {
        crate::tempfile::fs::close(file)
    }

    /// `ftruncate` to `len`, then `lseek` there.
    pub fn truncate(file: &mut File, len: u64) -> io::Result<()> {
        file.set_len(len)?;
        file.seek(SeekFrom::Start(len)).map(drop)
    }
}

#[cfg(not(feature = "sync"))]
mod sink {
    use std::io::{self, SeekFrom};
    use std::path::Path;

    use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

    use crate::tempfile::File;

    /// What a [`super::HashFile`] writes to: any unpinned
    /// [`tokio::io::AsyncWrite`].
    pub trait Sink: AsyncWrite + Unpin {}

    impl<T: AsyncWrite + Unpin + ?Sized> Sink for T {}

    /// The sink of a check-mode [`super::HashFile`].
    pub type NullSink = tokio::io::Sink;

    pub fn null_sink() -> NullSink {
        tokio::io::sink()
    }

    /// Writes `bytes` and waits until the sink has passed them on.
    pub async fn write_all<W: Sink + ?Sized>(sink: &mut W, bytes: &[u8]) -> io::Result<()> {
        sink.write_all(bytes).await?;
        sink.flush().await
    }

    /// `read_in_full`: read until `buf` is full or the file ends.
    pub async fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match file.read(&mut buf[filled..]).await {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }

    pub async fn open_read(path: &Path) -> io::Result<File> {
        File::open(path).await
    }

    pub async fn close(file: File) -> io::Result<()> {
        crate::tempfile::fs::close(file).await
    }

    /// `ftruncate` to `len`, then `lseek` there.
    pub async fn truncate(file: &mut File, len: u64) -> io::Result<()> {
        file.set_len(len).await?;
        file.seek(SeekFrom::Start(len)).await.map(drop)
    }
}
