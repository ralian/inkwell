# Git `git-zlib` and the `zlib-rs` crate

Git's `git-zlib.c` and `git-zlib.h` wrap zlib's `z_stream` in
`git_zstream`. The wrapper keeps `size_t` buffer sizes and totals, so
buffers can be larger than zlib's 32-bit counters, and it turns init
failures into `die()`. `inkwell::zlib` does the same over the `zlib-rs`
crate's stable `Deflate` and `Inflate` types. It uses neither the C zlib nor
`compat/zlib-compat.h`.

`rust/inkwell/tests/zlib.rs` builds a C program from `git-zlib.c` and the
system zlib, then checks:

- each side decompresses what the other compressed, for zlib, gzip and raw
  streams, levels -1 to 9, and output buffers of 7 bytes and 1 MiB;
- both report the same status for truncated, corrupt and wrongly wrapped
  data;
- `bound` is never below git's `git_deflate_bound`, and is enough to finish
  in one call;
- `end` returns what `git_deflate_end_gently` returns.

Unit tests in `src/zlib.rs` cover the loop that splits buffers into 1 GiB
pieces.

Compressed bytes are not compared, because `zlib-rs` follows zlib-ng and
does not produce the same bytes as the system zlib. Git does not need them
to match: object IDs hash the uncompressed data.

## API

Each call reads from the start of `input`, writes to the start of `output`,
and returns a `Progress` with the status and the number of bytes read and
written. That replaces git's `next_in`, `avail_in`, `next_out` and
`avail_out` fields.

| Git | Rust |
|---|---|
| `git_zstream` (inflating) | `zlib::Inflater` |
| `git_zstream` (deflating) | `zlib::Deflater` |
| `git_inflate_init` | `Inflater::new(Format::Zlib)` |
| `git_inflate_init_gzip_only` | `Inflater::new(Format::Gzip)` |
| none (zlib's `inflateInit2` with a window of -15) | `Inflater::new(Format::Raw)` |
| `git_inflate` | `Inflater::inflate` |
| `git_inflate_end` | drop the `Inflater` |
| `git_deflate_init` | `Deflater::new(Format::Zlib, level)` |
| `git_deflate_init_gzip` | `Deflater::new(Format::Gzip, level)` |
| `git_deflate_init_raw` | `Deflater::new(Format::Raw, level)` |
| `git_deflate` | `Deflater::deflate` |
| `git_deflate_bound` | `Deflater::bound` |
| `git_deflate_end_gently`, `git_deflate_end` | `Deflater::end` |
| `git_deflate_abort` | drop the `Deflater` |
| `total_in`, `total_out` | `total_in()`, `total_out()` (`u64`) |
| `z.msg` | `message()` |
| `Z_NO_FLUSH` (or `0`), `Z_SYNC_FLUSH`, `Z_FINISH` | `Flush::None`, `Flush::Sync`, `Flush::Finish` |
| `Z_OK`, `Z_BUF_ERROR`, `Z_STREAM_END` | `Ok(Status::Ok)`, `Ok(Status::BufError)`, `Ok(Status::StreamEnd)` |
| `Z_NEED_DICT`, `Z_DATA_ERROR`, `Z_STREAM_ERROR`, `Z_MEM_ERROR` | `Err(Error::NeedDict)`, `Err(Error::Data)`, `Err(Error::Stream)`, `Err(Error::Mem)` |
| `zerr_to_string` | `Error`'s `Display` |

## Kept from git

- Buffers are fed to the compressor in pieces of at most 1 GiB
  (`ZLIB_BUF_MAX`). Each call keeps going while `output` has room and the
  last piece of it was filled.
- `Flush::Finish` is passed only with the last piece of input.
- `Z_BUF_ERROR` is a normal status, not an error.

## Where Rust differs from git

- **Bad levels return `None`.** `Deflater::new` takes -1 to 9; git dies
  on anything else.
- **No `die` or `error` output.** Errors are returned; callers that log
  `inflate: ...` print the `Error` and `message()`. On `Z_MEM_ERROR` git
  dies; here it is `Err(Error::Mem)`.
- **`bound` can be larger than git's.** It is the larger of git's bound
  and `zlib-rs`'s bound for any settings. Git only uses it to size output
  buffers.
- **`end` is stricter after an unfinished `Z_FINISH`.** It returns
  `Error::Data` whenever the stream was started and never reached
  `StreamEnd`. zlib returns `Z_OK` once it has started on the end of the
  stream, even if that output never fit.
- **Counts after an error are not returned.** The `Err` carries no
  `Progress`; `total_in()` and `total_out()` still include what was used.

## Not covered yet

- `archive-tar.c` calls `deflateSetHeader` to write OS code 3 (Unix) into
  the gzip header, so archives are the same on every platform. The stable
  `zlib-rs` API cannot set a header, and it writes the OS code of the
  platform it was built for. On Unix that is the same byte. Porting
  `archive-tar` needs a header option, either from `zlib-rs` or by writing
  the gzip wrapper ourselves around `Format::Raw`.
- libgit2's `src/util/zstream` is a similar wrapper; it can use
  `inkwell::zlib` when it is ported.
