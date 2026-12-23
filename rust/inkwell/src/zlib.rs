//! Streaming zlib, gzip and raw deflate, from `git/git-zlib.c` and
//! `git/git-zlib.h`, on the `zlib-rs` crate.
//!
//! Git wraps zlib's `z_stream` in `git_zstream` so that buffers and totals
//! can be larger than zlib's 32-bit counters. [`Deflater`] and [`Inflater`]
//! do the same over slices: each call reads from the start of `input`,
//! writes to the start of `output`, and reports how much of each it used.
//! Errors are returned rather than passed to `die` or `error`.
//! `plan/git-zlib.md` lists the correspondence.
//!
//! ```
//! use inkwell::zlib::{Deflater, Flush, Format, Inflater, Status};
//!
//! let data = b"blob 5\0hello";
//! let mut deflater = Deflater::new(Format::Zlib, -1).unwrap();
//! let mut compressed = vec![0; deflater.bound(data.len())];
//! let done = deflater.deflate(data, &mut compressed, Flush::Finish).unwrap();
//! assert_eq!(done.status, Status::StreamEnd);
//! compressed.truncate(done.produced);
//! deflater.end().unwrap();
//!
//! let mut out = vec![0; data.len()];
//! let done = Inflater::new(Format::Zlib)
//!     .inflate(&compressed, &mut out, Flush::Finish)
//!     .unwrap();
//! assert_eq!((done.status, &out[..done.produced]), (Status::StreamEnd, &data[..]));
//! ```

use std::fmt;

use zlib_rs::{
    Deflate, DeflateConfig, DeflateError, DeflateFlush, Inflate, InflateError, InflateFlush,
};

/// The outcome of a call that did not fail (`Z_OK`, `Z_BUF_ERROR`,
/// `Z_STREAM_END`).
pub use zlib_rs::Status;

/// Largest buffer handed to the compressor in one step (`ZLIB_BUF_MAX`).
/// Longer buffers are fed in pieces of this size.
const BUF_MAX: usize = 1 << 30;
const WINDOW_BITS: u8 = 15;
const GZIP_WINDOW_BITS: u8 = WINDOW_BITS + 16;
const DEFAULT_LEVEL: i32 = -1;
const MAX_LEVEL: i32 = 9;

/// The wrapper around the deflate data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// A zlib header and Adler-32 trailer: loose objects and pack entries.
    Zlib,
    /// A gzip header and CRC-32 trailer: `git archive --format=tar.gz` and
    /// gzip-encoded HTTP bodies.
    Gzip,
    /// No wrapper: the entries of `git archive --format=zip`.
    Raw,
}

impl Format {
    fn deflate_window_bits(self) -> i32 {
        match self {
            Format::Zlib => i32::from(WINDOW_BITS),
            Format::Gzip => i32::from(GZIP_WINDOW_BITS),
            Format::Raw => -i32::from(WINDOW_BITS),
        }
    }

    fn wrapper_len(self) -> usize {
        match self {
            Format::Zlib => 6,
            Format::Gzip => 18,
            Format::Raw => 0,
        }
    }
}

/// How much output to force out at the end of a call (zlib's `flush`
/// argument).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flush {
    /// `Z_NO_FLUSH` (git also passes a plain `0`): let the stream decide.
    #[default]
    None,
    /// `Z_SYNC_FLUSH`: write everything so far, aligned to a byte.
    Sync,
    /// `Z_FINISH`: this is the last of the input; end the stream.
    Finish,
}

impl From<Flush> for DeflateFlush {
    fn from(flush: Flush) -> Self {
        match flush {
            Flush::None => DeflateFlush::NoFlush,
            Flush::Sync => DeflateFlush::SyncFlush,
            Flush::Finish => DeflateFlush::Finish,
        }
    }
}

impl From<Flush> for InflateFlush {
    fn from(flush: Flush) -> Self {
        match flush {
            Flush::None => InflateFlush::NoFlush,
            Flush::Sync => InflateFlush::SyncFlush,
            Flush::Finish => InflateFlush::Finish,
        }
    }
}

/// A failed call. `Z_BUF_ERROR` is not an error here, as in git: it is
/// [`Status::BufError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `Z_NEED_DICT`: the stream was compressed with a preset dictionary.
    NeedDict,
    /// `Z_DATA_ERROR`: the input is corrupt, or a deflate stream was ended
    /// before it was finished.
    Data,
    /// `Z_STREAM_ERROR`: the stream is in an inconsistent state.
    Stream,
    /// `Z_MEM_ERROR`: an allocation failed. Git dies on this one.
    Mem,
}

impl fmt::Display for Error {
    /// Git's `zerr_to_string` text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::NeedDict => "needs dictionary",
            Error::Data => "data stream error",
            Error::Stream => "stream consistency error",
            Error::Mem => "out of memory",
        })
    }
}

impl std::error::Error for Error {}

impl From<InflateError> for Error {
    fn from(e: InflateError) -> Self {
        match e {
            InflateError::NeedDict { .. } => Error::NeedDict,
            InflateError::StreamError => Error::Stream,
            InflateError::DataError => Error::Data,
            InflateError::MemError => Error::Mem,
        }
    }
}

impl From<DeflateError> for Error {
    fn from(e: DeflateError) -> Self {
        match e {
            DeflateError::StreamError => Error::Stream,
            DeflateError::DataError => Error::Data,
            DeflateError::MemError => Error::Mem,
        }
    }
}

/// What one call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// `Ok`: more input or output space is needed. `BufError`: no progress
    /// was possible, which is normal when `output` is full. `StreamEnd`: the
    /// stream is complete.
    pub status: Status,
    /// Bytes read from the start of `input`.
    pub consumed: usize,
    /// Bytes written to the start of `output`.
    pub produced: usize,
}

/// What one piece of [`drive`] did: the status, then the bytes read and
/// written.
type Step = (Result<Status, Error>, usize, usize);

/// Run `step` over `input` and `output` in pieces of at most `max` bytes
/// ([`BUF_MAX`]), as git's `git_inflate` and `git_deflate` do.
///
/// `step` gets one piece of each buffer and the flush to use, and returns
/// the status and the bytes it read and wrote. `Finish` is only passed with
/// the last piece of input. Another piece is run while `output` has room
/// but the last piece of it was filled.
fn drive(
    input: &[u8],
    output: &mut [u8],
    flush: Flush,
    max: usize,
    mut step: impl FnMut(&[u8], &mut [u8], Flush) -> Step,
) -> Result<Progress, Error> {
    let (mut consumed, mut produced) = (0, 0);
    loop {
        let rest = &input[consumed..];
        let piece_in = &rest[..rest.len().min(max)];
        let piece_flush = if piece_in.len() == rest.len() {
            flush
        } else {
            Flush::None
        };
        let out = &mut output[produced..];
        let room = out.len().min(max);
        let (status, read, written) = step(piece_in, &mut out[..room], piece_flush);
        consumed += read;
        produced += written;
        let status = status?;
        let more = produced < output.len()
            && written == room
            && matches!(status, Status::Ok | Status::BufError);
        if !more {
            return Ok(Progress {
                status,
                consumed,
                produced,
            });
        }
    }
}

/// A decompressor (`git_zstream` after `git_inflate_init`). Dropping it is
/// `git_inflate_end`.
pub struct Inflater {
    inner: Inflate,
}

impl Inflater {
    /// A decompressor for `format` (`git_inflate_init` for
    /// [`Format::Zlib`], `git_inflate_init_gzip_only` for [`Format::Gzip`]).
    ///
    /// A gzip decompressor rejects zlib data with [`Error::Data`], and the
    /// other way round. Git has no raw decompressor; [`Format::Raw`] is
    /// `inflateInit2` with a window of -15.
    ///
    /// # Arguments
    ///
    /// * `format`: the wrapper the compressed data has.
    pub fn new(format: Format) -> Self {
        let inner = match format {
            Format::Zlib => Inflate::new(true, WINDOW_BITS),
            Format::Gzip => Inflate::new(true, GZIP_WINDOW_BITS),
            Format::Raw => Inflate::new(false, WINDOW_BITS),
        };
        Inflater { inner }
    }

    /// Decompress from `input` into `output` (`git_inflate`).
    ///
    /// Call again with the rest of the input and more room until the status
    /// is [`Status::StreamEnd`]. Git's callers that log `inflate: ...` on
    /// failure print the [`Error`] and [`message`](Self::message).
    ///
    /// # Arguments
    ///
    /// * `input`: compressed bytes; the first `consumed` of them are used.
    /// * `output`: room for decompressed bytes; the first `produced` are
    ///   written.
    /// * `flush`: [`Flush::Finish`] when `input` holds the rest of the
    ///   stream. Decompression gives the same bytes either way.
    ///
    /// # Errors
    ///
    /// [`Error::Data`] for corrupt data or the wrong [`Format`], and
    /// [`Error::NeedDict`] for a stream that needs a preset dictionary. The
    /// error carries no [`Progress`]; [`total_in`](Self::total_in) and
    /// [`total_out`](Self::total_out) still count what was used.
    pub fn inflate(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: Flush,
    ) -> Result<Progress, Error> {
        let inner = &mut self.inner;
        drive(
            input,
            output,
            flush,
            BUF_MAX,
            |piece_in, piece_out, flush| {
                let (before_in, before_out) = (inner.total_in(), inner.total_out());
                let status = inner
                    .decompress(piece_in, piece_out, flush.into())
                    .map_err(Error::from);
                let read = (inner.total_in() - before_in) as usize;
                let written = (inner.total_out() - before_out) as usize;
                (status, read, written)
            },
        )
    }

    /// Compressed bytes read so far (`total_in`).
    pub fn total_in(&self) -> u64 {
        self.inner.total_in()
    }

    /// Decompressed bytes written so far (`total_out`).
    pub fn total_out(&self) -> u64 {
        self.inner.total_out()
    }

    /// The library's message for the last error (`z.msg`), if it gave one.
    pub fn message(&self) -> Option<&'static str> {
        self.inner.error_message()
    }
}

/// A compressor (`git_zstream` after `git_deflate_init`). Dropping it
/// without [`end`](Self::end) is `git_deflate_abort`.
pub struct Deflater {
    inner: Deflate,
    format: Format,
    started: bool,
    finished: bool,
}

impl Deflater {
    /// A compressor for `format` (`git_deflate_init`,
    /// `git_deflate_init_gzip` and `git_deflate_init_raw`).
    ///
    /// Returns `None` if `level` is not -1 to 9; git dies instead.
    ///
    /// # Arguments
    ///
    /// * `format`: the wrapper to write around the deflate data.
    /// * `level`: 0 (store) to 9 (smallest), or -1 for the library default,
    ///   as in `core.compression`.
    pub fn new(format: Format, level: i32) -> Option<Self> {
        (DEFAULT_LEVEL..=MAX_LEVEL)
            .contains(&level)
            .then(|| Deflater {
                inner: Deflate::new_with_config(DeflateConfig {
                    level,
                    window_bits: format.deflate_window_bits(),
                    ..DeflateConfig::default()
                }),
                format,
                started: false,
                finished: false,
            })
    }

    /// Compress from `input` into `output` (`git_deflate`).
    ///
    /// Pass [`Flush::Finish`] with the last of the input, and call again
    /// with more room until the status is [`Status::StreamEnd`]. With an
    /// `output` of [`bound`](Self::bound) bytes, one call finishes.
    ///
    /// # Arguments
    ///
    /// * `input`: bytes to compress; the first `consumed` of them are used.
    /// * `output`: room for compressed bytes; the first `produced` are
    ///   written.
    /// * `flush`: how much to force out; see [`Flush`].
    ///
    /// # Errors
    ///
    /// [`Error::Stream`] if the stream is misused, for example called
    /// without [`Flush::Finish`] after it finished. As with [`Inflater::inflate`], the totals
    /// still count what was used.
    pub fn deflate(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: Flush,
    ) -> Result<Progress, Error> {
        self.started |= !output.is_empty();
        let inner = &mut self.inner;
        let progress = drive(
            input,
            output,
            flush,
            BUF_MAX,
            |piece_in, piece_out, flush| {
                let (before_in, before_out) = (inner.total_in(), inner.total_out());
                let status = inner
                    .compress(piece_in, piece_out, flush.into())
                    .map_err(Error::from);
                let read = (inner.total_in() - before_in) as usize;
                let written = (inner.total_out() - before_out) as usize;
                (status, read, written)
            },
        )?;
        self.finished |= progress.status == Status::StreamEnd;
        Ok(progress)
    }

    /// The most bytes compressing `size` bytes can take, wrapper included
    /// (`git_deflate_bound`).
    ///
    /// This is the larger of two bounds, so it is never smaller than git's
    /// and a buffer of this size is always enough to finish in one call:
    ///
    /// * zlib's `deflateBound` for git's window (15) and memory level (8),
    ///   which is what git returns;
    /// * `zlib-rs`'s bound for any settings, which is larger except for
    ///   very short inputs.
    ///
    /// # Arguments
    ///
    /// * `size`: the number of bytes to compress.
    pub fn bound(&self, size: usize) -> usize {
        let zlib = size + (size >> 12) + (size >> 14) + (size >> 25) + 7;
        let zlib_rs = zlib_rs::compress_bound(size) - Format::Zlib.wrapper_len();
        zlib.max(zlib_rs) + self.format.wrapper_len()
    }

    /// Compressed bytes written so far (`total_out`).
    pub fn total_out(&self) -> u64 {
        self.inner.total_out()
    }

    /// Bytes read so far (`total_in`).
    pub fn total_in(&self) -> u64 {
        self.inner.total_in()
    }

    /// The library's message for the last error (`z.msg`), if it gave one.
    pub fn message(&self) -> Option<&'static str> {
        self.inner.error_message()
    }

    /// Free the compressor and report whether the stream was complete
    /// (`git_deflate_end_gently`; `git_deflate_end` also logs the error).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Data`] if [`deflate`](Self::deflate) was called
    /// with room for output but the stream never reached
    /// [`Status::StreamEnd`]. zlib only reports this while it is still
    /// taking input, and returns `Z_OK` once it has started on the end of a
    /// stream whose output did not fit; this reports that case as
    /// incomplete too.
    pub fn end(self) -> Result<(), Error> {
        if self.started && !self.finished {
            Err(Error::Data)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, Flush, Progress, Status, Step, drive};

    /// A step that copies bytes, as a stored stream would, and records the
    /// size and flush of each piece it was given.
    fn copy_step(
        calls: &mut Vec<(usize, usize, Flush)>,
    ) -> impl FnMut(&[u8], &mut [u8], Flush) -> Step + '_ {
        |input, output, flush| {
            calls.push((input.len(), output.len(), flush));
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            let status = match (n == input.len(), flush) {
                (true, Flush::Finish) => Status::StreamEnd,
                _ if n == 0 => Status::BufError,
                _ => Status::Ok,
            };
            (Ok(status), n, n)
        }
    }

    #[test]
    fn long_buffers_are_fed_in_pieces() {
        let input: Vec<u8> = (0..10).collect();
        let mut output = [0; 10];
        let mut calls = Vec::new();
        let p = drive(&input, &mut output, Flush::Finish, 4, copy_step(&mut calls)).unwrap();
        assert_eq!(
            p,
            Progress {
                status: Status::StreamEnd,
                consumed: 10,
                produced: 10
            }
        );
        assert_eq!(output.as_slice(), input.as_slice());
        assert_eq!(
            calls,
            [
                (4, 4, Flush::None),
                (4, 4, Flush::None),
                (2, 2, Flush::Finish)
            ]
        );
    }

    #[test]
    fn stops_when_output_is_full() {
        let input = [1; 10];
        let mut output = [0; 6];
        let mut calls = Vec::new();
        let p = drive(&input, &mut output, Flush::Finish, 4, copy_step(&mut calls)).unwrap();
        assert_eq!((p.status, p.consumed, p.produced), (Status::Ok, 6, 6));
        assert_eq!(calls, [(4, 4, Flush::None), (4, 2, Flush::None)]);
    }

    #[test]
    fn stops_when_a_piece_of_output_is_not_filled() {
        let mut output = [0; 10];
        let mut calls = Vec::new();
        let p = drive(&[1; 3], &mut output, Flush::None, 4, copy_step(&mut calls)).unwrap();
        assert_eq!((p.status, p.consumed, p.produced), (Status::Ok, 3, 3));
        assert_eq!(calls, [(3, 4, Flush::None)]);
    }

    #[test]
    fn errors_stop_the_loop() {
        let mut output = [0; 10];
        let result = drive(&[1; 10], &mut output, Flush::Finish, 4, |_, _, _| {
            (Err(Error::Data), 0, 0)
        });
        assert_eq!(result, Err(Error::Data));
    }
}
