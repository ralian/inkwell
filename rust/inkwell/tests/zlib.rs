//! Git's zlib wrappers, matching `git/git-zlib.c`.
//!
//! A C program built from `git-zlib.c` and the system zlib compresses and
//! decompresses the same inputs as `inkwell::zlib`. Each side must
//! decompress what the other compressed, and both must report the same
//! status for corrupt and truncated data.

mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use common::{Rng, git_dir};
use inkwell::zlib::{Deflater, Error, Flush, Format, Inflater, Status};

/// `zlib FORMAT ...` reads stdin and writes the result to stdout. The exit
/// code is the last zlib status plus 10.
///
/// - `deflate FORMAT LEVEL CHUNK`: compress with `Z_FINISH`, `CHUNK` bytes
///   of output at a time.
/// - `inflate FORMAT CHUNK`: decompress the same way.
/// - `bound FORMAT LEVEL SIZE`: print `git_deflate_bound`.
/// - `end FORMAT STATE`: print `git_deflate_end_gently` after no input
///   (0), unfinished input (1) or a finished stream (2).
const C_PROGRAM: &str = r#"#include "git-compat-util.h"
#include "git-zlib.h"

#undef error
NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

int error(const char *err UNUSED, ...)
{
	return -1;
}

NORETURN void BUG_fl(const char *file UNUSED, int line UNUSED,
		     const char *fmt UNUSED, ...)
{
	abort();
}

static unsigned char *slurp(size_t *len)
{
	size_t cap = 65536, n;
	unsigned char *buf = malloc(cap);

	*len = 0;
	while ((n = fread(buf + *len, 1, cap - *len, stdin)) > 0) {
		*len += n;
		if (*len == cap)
			buf = realloc(buf, cap *= 2);
	}
	return buf;
}

static void deflate_init(git_zstream *s, char format, int level)
{
	if (format == 'z')
		git_deflate_init(s, level);
	else if (format == 'g')
		git_deflate_init_gzip(s, level);
	else
		git_deflate_init_raw(s, level);
}

static int pump(git_zstream *s, int deflating, size_t chunk)
{
	unsigned char *out = malloc(chunk);
	int status;

	do {
		s->next_out = out;
		s->avail_out = chunk;
		status = deflating ? git_deflate(s, Z_FINISH)
				   : git_inflate(s, Z_FINISH);
		fwrite(out, 1, chunk - s->avail_out, stdout);
	} while (status == Z_OK || (status == Z_BUF_ERROR && !s->avail_out));
	free(out);
	return status;
}

int main(int argc UNUSED, char **argv)
{
	git_zstream s;
	char format = argv[2][0];
	size_t len;
	unsigned char *in;
	int status;

	memset(&s, 0, sizeof(s));
	if (!strcmp(argv[1], "bound")) {
		deflate_init(&s, format, atoi(argv[3]));
		printf("%zu\n", git_deflate_bound(&s, strtoul(argv[4], NULL, 10)));
		git_deflate_end(&s);
		return 0;
	}
	if (!strcmp(argv[1], "end")) {
		static unsigned char text[100], out[4096];
		int state = atoi(argv[3]);

		deflate_init(&s, format, -1);
		if (state) {
			s.next_in = text;
			s.avail_in = sizeof(text);
			s.next_out = out;
			s.avail_out = sizeof(out);
			git_deflate(&s, state == 2 ? Z_FINISH : Z_NO_FLUSH);
		}
		printf("%d\n", git_deflate_end_gently(&s));
		return 0;
	}

	in = slurp(&len);
	if (!strcmp(argv[1], "deflate")) {
		deflate_init(&s, format, atoi(argv[3]));
		s.next_in = in;
		s.avail_in = len;
		status = pump(&s, 1, strtoul(argv[4], NULL, 10));
		git_deflate_end(&s);
	} else {
		s.next_in = in;
		s.avail_in = len;
		if (format == 'z')
			git_inflate_init(&s);
		else if (format == 'g')
			git_inflate_init_gzip_only(&s);
		else if (inflateInit2(&s.z, -15) != Z_OK)
			abort();
		status = pump(&s, 0, strtoul(argv[3], NULL, 10));
		git_inflate_end(&s);
	}
	free(in);
	fflush(stdout);
	return status + 10;
}
"#;

const FORMATS: [Format; 3] = [Format::Zlib, Format::Gzip, Format::Raw];
const LEVELS: [i32; 6] = [-1, 0, 1, 4, 6, 9];
const CHUNKS: [usize; 2] = [7, 1 << 20];

fn format_arg(format: Format) -> &'static str {
    match format {
        Format::Zlib => "z",
        Format::Gzip => "g",
        Format::Raw => "r",
    }
}

fn c_binary() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let git = git_dir();
        let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let src = tmp.join("zlib_probe.c");
        let bin = tmp.join("zlib_probe");
        std::fs::write(&src, C_PROGRAM).unwrap();
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
        let out = Command::new(&cc)
            .arg(format!("-I{}", git.display()))
            .arg("-o")
            .arg(&bin)
            .arg(&src)
            .arg(git.join("git-zlib.c"))
            .arg("-lz")
            .output()
            .unwrap_or_else(|e| panic!("failed to run {cc}: {e}"));
        assert!(
            out.status.success(),
            "{cc} failed to compile the zlib probe:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        bin
    })
}

/// Run the C program; returns the zlib status and stdout.
fn c_zlib(args: &[String], input: &[u8]) -> (i32, Vec<u8>) {
    let mut child = Command::new(c_binary())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run zlib probe");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input).unwrap());
    let out = child.wait_with_output().expect("zlib probe output");
    writer.join().unwrap();
    let code = out.status.code().expect("zlib probe exited by signal");
    (code - 10, out.stdout)
}

fn c_deflate(format: Format, level: i32, data: &[u8]) -> Vec<u8> {
    let args = ["deflate", format_arg(format), &level.to_string(), "65536"].map(String::from);
    let (status, out) = c_zlib(&args, data);
    assert_eq!(status, 1, "C deflate did not reach Z_STREAM_END");
    out
}

fn c_inflate(format: Format, data: &[u8], chunk: usize) -> (i32, Vec<u8>) {
    let args = ["inflate", format_arg(format), &chunk.to_string()].map(String::from);
    c_zlib(&args, data)
}

/// The zlib status code for a Rust result.
fn code(result: Result<Status, Error>) -> i32 {
    match result {
        Ok(Status::Ok) => 0,
        Ok(Status::StreamEnd) => 1,
        Ok(Status::BufError) => -5,
        Err(Error::NeedDict) => 2,
        Err(Error::Stream) => -2,
        Err(Error::Data) => -3,
        Err(Error::Mem) => -4,
    }
}

/// Compress `data` with `Z_FINISH`, `chunk` bytes of output at a time.
fn rust_deflate(format: Format, level: i32, data: &[u8], chunk: usize) -> Vec<u8> {
    let mut d = Deflater::new(format, level).unwrap();
    let (mut out, mut buf, mut input) = (Vec::new(), vec![0; chunk], data);
    loop {
        let p = d.deflate(input, &mut buf, Flush::Finish).unwrap();
        input = &input[p.consumed..];
        out.extend_from_slice(&buf[..p.produced]);
        if p.status == Status::StreamEnd {
            break;
        }
    }
    assert_eq!(d.total_in(), data.len() as u64);
    assert_eq!(d.total_out(), out.len() as u64);
    d.end().unwrap();
    out
}

/// Decompress `data` with `Z_FINISH`, `chunk` bytes of output at a time,
/// stopping as the C program does.
fn rust_inflate(format: Format, data: &[u8], chunk: usize) -> (Result<Status, Error>, Vec<u8>) {
    let mut inf = Inflater::new(format);
    let (mut out, mut buf, mut input) = (Vec::new(), vec![0; chunk], data);
    loop {
        match inf.inflate(input, &mut buf, Flush::Finish) {
            Err(e) => return (Err(e), out),
            Ok(p) => {
                input = &input[p.consumed..];
                out.extend_from_slice(&buf[..p.produced]);
                let full = p.produced == chunk;
                let again = p.status == Status::Ok || (p.status == Status::BufError && full);
                if !again {
                    return (Ok(p.status), out);
                }
            }
        }
    }
}

fn inputs() -> Vec<(&'static str, Vec<u8>)> {
    let mut rng = Rng::new(0x9e37_79b9_7f4a_7c15);
    vec![
        ("empty", Vec::new()),
        ("short", b"hello, world\n".to_vec()),
        ("text", rng.text(5000)),
        ("binary", rng.bytes(70_000)),
        ("repeated", b"git ".repeat(50_000)),
    ]
}

#[test]
fn c_inflates_rust_deflate() {
    for (name, data) in inputs() {
        for format in FORMATS {
            for level in LEVELS {
                for chunk in CHUNKS {
                    let compressed = rust_deflate(format, level, &data, chunk);
                    let (status, out) = c_inflate(format, &compressed, 4096);
                    let case = format!("{name} {format:?} level {level} chunk {chunk}");
                    assert_eq!(status, 1, "{case}: C status");
                    assert!(out == data, "{case}: C inflated different bytes");
                }
            }
        }
    }
}

#[test]
fn rust_inflates_c_deflate() {
    for (name, data) in inputs() {
        for format in FORMATS {
            for level in LEVELS {
                let compressed = c_deflate(format, level, &data);
                for chunk in CHUNKS {
                    let case = format!("{name} {format:?} level {level} chunk {chunk}");
                    let (status, out) = rust_inflate(format, &compressed, chunk);
                    assert_eq!(status, Ok(Status::StreamEnd), "{case}");
                    assert!(out == data, "{case}: inflated different bytes");
                }
            }
        }
    }
}

#[test]
fn split_input_with_flushes() {
    let data = Rng::new(7).text(800);
    let (head, tail) = data.split_at(data.len() / 3);
    for (format, flush) in FORMATS
        .into_iter()
        .flat_map(|f| [(f, Flush::None), (f, Flush::Sync)])
    {
        let mut d = Deflater::new(format, 6).unwrap();
        let mut out = vec![0; d.bound(data.len()) + 16];
        let first = d.deflate(head, &mut out, flush).unwrap();
        assert_eq!(first.consumed, head.len());
        let second = d
            .deflate(tail, &mut out[first.produced..], Flush::Finish)
            .unwrap();
        assert_eq!(second.status, Status::StreamEnd);
        out.truncate(first.produced + second.produced);
        d.end().unwrap();

        let (status, inflated) = c_inflate(format, &out, 4096);
        assert_eq!(status, 1, "{format:?} {flush:?}");
        assert!(
            inflated == data,
            "{format:?} {flush:?}: C inflated different bytes"
        );
    }
}

#[test]
fn corrupt_and_truncated_input_match_c() {
    let data = Rng::new(11).text(600);
    for format in FORMATS {
        let compressed = c_deflate(format, 6, &data);
        let mut cases = vec![
            ("truncated", compressed[..compressed.len() / 2].to_vec()),
            ("no trailer", compressed[..compressed.len() - 2].to_vec()),
            ("garbage", Rng::new(3).bytes(200)),
        ];
        for at in [0, 1, 5, compressed.len() / 2, compressed.len() - 1] {
            let mut bad = compressed.clone();
            bad[at] ^= 0x55;
            cases.push(("flipped", bad));
        }
        for (name, input) in cases {
            for chunk in [7, 4096] {
                let (c_status, _) = c_inflate(format, &input, chunk);
                let (rust, _) = rust_inflate(format, &input, chunk);
                assert_eq!(code(rust), c_status, "{format:?} {name} chunk {chunk}");
            }
        }
    }
}

#[test]
fn inflate_rejects_the_other_wrapper_like_c() {
    let data = b"wrapped".repeat(100);
    for (wrote, reads) in [
        (Format::Zlib, Format::Gzip),
        (Format::Gzip, Format::Zlib),
        (Format::Raw, Format::Zlib),
    ] {
        let compressed = c_deflate(wrote, 6, &data);
        let (c_status, _) = c_inflate(reads, &compressed, 4096);
        let (rust, _) = rust_inflate(reads, &compressed, 4096);
        assert_eq!(code(rust), c_status, "{wrote:?} read as {reads:?}");
    }
}

#[test]
fn bound_covers_c_bound_and_finishes_in_one_call() {
    let mut rng = Rng::new(5);
    for format in FORMATS {
        for size in [0, 1, 100, 4096, 65_537, 1 << 20] {
            for level in [-1, 0, 9] {
                let d = Deflater::new(format, level).unwrap();
                let args = [
                    "bound",
                    format_arg(format),
                    &level.to_string(),
                    &size.to_string(),
                ]
                .map(String::from);
                let (_, out) = c_zlib(&args, b"");
                let c_bound: usize = String::from_utf8(out).unwrap().trim().parse().unwrap();
                assert!(
                    d.bound(size) >= c_bound,
                    "{format:?} level {level} size {size}"
                );

                let mut d = d;
                let data = rng.bytes(size);
                let mut out = vec![0; d.bound(size)];
                let p = d.deflate(&data, &mut out, Flush::Finish).unwrap();
                assert_eq!(
                    p.status,
                    Status::StreamEnd,
                    "{format:?} level {level} size {size}"
                );
            }
        }
    }
}

#[test]
fn end_reports_unfinished_streams_like_c() {
    for format in FORMATS {
        for state in 0..3 {
            let args = ["end", format_arg(format), &state.to_string()].map(String::from);
            let (_, out) = c_zlib(&args, b"");
            let c_status: i32 = String::from_utf8(out).unwrap().trim().parse().unwrap();

            let mut d = Deflater::new(format, -1).unwrap();
            if state > 0 {
                let flush = if state == 2 {
                    Flush::Finish
                } else {
                    Flush::None
                };
                d.deflate(&[0; 100], &mut [0; 4096], flush).unwrap();
            }
            let rust = d.end().map(|()| Status::Ok);
            assert_eq!(code(rust), c_status, "{format:?} state {state}");
        }
    }
}

#[test]
fn levels_outside_git_range_are_rejected() {
    for level in [-2, 10, i32::MIN, i32::MAX] {
        assert!(
            Deflater::new(Format::Zlib, level).is_none(),
            "level {level}"
        );
    }
}

#[test]
fn empty_output_makes_no_progress() {
    let mut d = Deflater::new(Format::Zlib, 6).unwrap();
    let p = d.deflate(b"data", &mut [], Flush::Finish).unwrap();
    assert_eq!((p.status, p.consumed, p.produced), (Status::BufError, 0, 0));

    let compressed = c_deflate(Format::Zlib, 6, b"data");
    let mut inf = Inflater::new(Format::Zlib);
    let p = inf.inflate(&compressed, &mut [], Flush::Finish).unwrap();
    assert_eq!((p.status, p.produced), (Status::BufError, 0));
}
