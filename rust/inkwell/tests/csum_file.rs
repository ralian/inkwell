//! `inkwell::csum_file` against git's `csum-file.c`.
//!
//! A C program built from `csum-file.c`, `hash.c` and git's block SHA-1
//! and SHA-256 runs a script of `hashwrite`, CRC, checkpoint and truncate
//! calls on a file, and prints the CRCs, totals and final hash. The Rust
//! side runs the same script through a [`HashFile`]. The printed lines and
//! the written files must be the same, and check mode must fail with git's
//! messages. Each test runs blocking under `sync` and on tokio under
//! `async`:
//!
//! ```sh
//! cargo test -p inkwell-vcs --test csum_file
//! cargo test -p inkwell-vcs --test csum_file --no-default-features --features async
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use common::{Rng, git_dir};
use inkwell::csum_file::{HashFile, HashFileOptions, Trailer, checksum_valid};
use inkwell::hash::HashAlgo;
#[cfg(not(feature = "sync"))]
use inkwell::tempfile::File;

/// `csum ALGO PATH BUFLEN SKIP TRAILER OP...` reads the data for `w` ops
/// from stdin and writes a hashfile to `PATH`, or checks against it if
/// `PATH` starts with `check:`. Output is one line per `e` and `T` op and
/// a final `hash` line. `die` prints its message on stderr and exits 128.
///
/// `valid ALGO PATH` prints `hashfile_checksum_valid` for the file.
const C_PROGRAM: &str = r#"#include "git-compat-util.h"
#include "csum-file.h"
#include "hex.h"
#include "progress.h"

NORETURN void die(const char *err, ...)
{
	va_list ap;
	va_start(ap, err);
	vfprintf(stderr, err, ap);
	va_end(ap);
	fflush(stderr);
	_exit(128);
}

NORETURN void die_errno(const char *err, ...)
{
	va_list ap;
	va_start(ap, err);
	vfprintf(stderr, err, ap);
	va_end(ap);
	fprintf(stderr, ": %s", strerror(errno));
	fflush(stderr);
	_exit(128);
}

NORETURN void BUG_fl(const char *file UNUSED, int line UNUSED, const char *fmt UNUSED, ...)
{
	abort();
}

void *xmalloc(size_t size)
{
	void *p = malloc(size ? size : 1);
	if (!p)
		abort();
	return p;
}

int xopen(const char *path, int flags, ...)
{
	va_list ap;
	int mode, fd;
	va_start(ap, flags);
	mode = (flags & O_CREAT) ? va_arg(ap, int) : 0;
	va_end(ap);
	fd = open(path, flags, mode);
	if (fd < 0)
		die_errno("could not open '%s'", path);
	return fd;
}

ssize_t read_in_full(int fd, void *buf, size_t count)
{
	char *p = buf;
	ssize_t total = 0;
	while (count > 0) {
		ssize_t n = read(fd, p, count);
		if (n < 0 && errno == EINTR)
			continue;
		if (n < 0)
			return -1;
		if (n == 0)
			break;
		count -= n;
		p += n;
		total += n;
	}
	return total;
}

ssize_t write_in_full(int fd, const void *buf, size_t count)
{
	const char *p = buf;
	ssize_t total = 0;
	while (count > 0) {
		ssize_t n = write(fd, p, count);
		if (n < 0 && errno == EINTR)
			continue;
		if (n < 0)
			return -1;
		count -= n;
		p += n;
		total += n;
	}
	return total;
}

void fsync_component_or_die(enum fsync_component component UNUSED, int fd UNUSED,
			    const char *msg UNUSED)
{
}

void display_throughput(struct progress *progress UNUSED, uint64_t total UNUSED)
{
}

char *oid_to_hex_r(char *out, const struct object_id *oid UNUSED)
{
	*out = 0;
	return out;
}

static unsigned char *slurp(int fd, size_t *len)
{
	size_t cap = 65536;
	ssize_t n;
	unsigned char *buf = malloc(cap);

	*len = 0;
	while ((n = read(fd, buf + *len, cap - *len)) > 0) {
		*len += n;
		if (*len == cap)
			buf = realloc(buf, cap *= 2);
	}
	return buf;
}

static void print_hex(const unsigned char *hash, size_t len)
{
	size_t i;
	for (i = 0; i < len; i++)
		printf("%02x", hash[i]);
	printf("\n");
}

int main(int argc, char **argv)
{
	const struct git_hash_algo *algo = &hash_algos[atoi(argv[2])];
	struct hashfile *f;
	struct hashfile_checkpoint checkpoint;
	struct hashfd_options opts = { 0 };
	unsigned char result[GIT_MAX_RAWSZ];
	size_t len, pos = 0;
	unsigned char *data;
	int i;

	if (!strcmp(argv[1], "valid")) {
		int fd = xopen(argv[3], O_RDONLY);
		data = slurp(fd, &len);
		printf("%d\n", hashfile_checksum_valid(algo, data, len) ? 1 : 0);
		return 0;
	}

	data = slurp(0, &len);
	opts.buffer_len = strtoul(argv[4], NULL, 10);
	if (!strncmp(argv[3], "check:", 6)) {
		f = hashfd_check(algo, argv[3] + 6);
	} else {
		int fd = xopen(argv[3], O_RDWR | O_CREAT | O_TRUNC, 0666);
		f = hashfd_ext(algo, fd, argv[3], &opts);
	}
	f->skip_hash = atoi(argv[5]);
	hashfile_checkpoint_init(f, &checkpoint);

	for (i = 7; i < argc; i++) {
		const char *op = argv[i];
		switch (op[0]) {
		case 'w': {
			size_t n = strtoul(op + 1, NULL, 10);
			hashwrite(f, data + pos, n);
			pos += n;
			break;
		}
		case '1':
			hashwrite_u8(f, strtoul(op + 1, NULL, 10));
			break;
		case '4':
			hashwrite_be32(f, strtoul(op + 1, NULL, 10));
			break;
		case '8':
			hashwrite_be64(f, strtoull(op + 1, NULL, 10));
			break;
		case 'b':
			crc32_begin(f);
			break;
		case 'e':
			printf("crc %08x\n", crc32_end(f));
			break;
		case 'k':
			hashfile_checkpoint(f, &checkpoint);
			break;
		case 't':
			if (hashfile_truncate(f, &checkpoint))
				die("truncate failed");
			break;
		case 'f':
			hashflush(f);
			break;
		case 'T':
			printf("total %"PRIuMAX"\n", (uintmax_t)hashfile_total(f));
			break;
		default:
			abort();
		}
	}
	hashfile_checkpoint_release(&checkpoint);
	finalize_hashfile(f, result, FSYNC_COMPONENT_INDEX,
			  CSUM_CLOSE | (atoi(argv[6]) ? CSUM_HASH_IN_STREAM : 0));
	printf("hash ");
	print_hex(result, algo->rawsz);
	return 0;
}
"#;

fn c_binary() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let git = git_dir();
        let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let src = tmp.join("csum_file_probe.c");
        let bin = tmp.join(if cfg!(feature = "sync") {
            "csum_file_probe_sync"
        } else {
            "csum_file_probe_async"
        });
        std::fs::write(&src, C_PROGRAM).unwrap();
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
        let out = Command::new(&cc)
            .args(["-DSHA1_BLK", "-DSHA256_BLK", "-DNO_OPENSSL"])
            .arg(format!("-I{}", git.display()))
            .arg("-o")
            .arg(&bin)
            .arg(&src)
            .args(
                [
                    "csum-file.c",
                    "hash.c",
                    "block-sha1/sha1.c",
                    "sha256/block/sha256.c",
                ]
                .map(|f| git.join(f)),
            )
            .arg("-lz")
            .output()
            .unwrap_or_else(|e| panic!("failed to run {cc}: {e}"));
        assert!(
            out.status.success(),
            "{cc} failed to compile the csum-file probe:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        bin
    })
}

/// One call on a hashfile.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// `hashwrite` of the next `n` bytes of the data.
    Write(usize),
    U8(u8),
    Be32(u32),
    Be64(u64),
    CrcBegin,
    /// `crc32_end`; prints `crc %08x`.
    CrcEnd,
    Checkpoint,
    Truncate,
    Flush,
    /// `hashfile_total`; prints `total N`.
    Total,
}

impl Op {
    fn arg(self) -> String {
        match self {
            Op::Write(n) => format!("w{n}"),
            Op::U8(v) => format!("1{v}"),
            Op::Be32(v) => format!("4{v}"),
            Op::Be64(v) => format!("8{v}"),
            Op::CrcBegin => "b".into(),
            Op::CrcEnd => "e".into(),
            Op::Checkpoint => "k".into(),
            Op::Truncate => "t".into(),
            Op::Flush => "f".into(),
            Op::Total => "T".into(),
        }
    }
}

/// A run of a script: algorithm, buffer size, options and the data.
struct Case {
    name: String,
    algo: HashAlgo,
    buffer_len: usize,
    skip_hash: bool,
    trailer: Trailer,
    ops: Vec<Op>,
    data: Vec<u8>,
}

/// The output of a run: printed lines, or the error message.
type Outcome = Result<Vec<String>, String>;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn algo_arg(algo: HashAlgo) -> String {
    algo.id().to_string()
}

fn run_c(case: &Case, path: &str) -> Outcome {
    let mut child = Command::new(c_binary())
        .arg("write")
        .arg(algo_arg(case.algo))
        .arg(path)
        .arg(case.buffer_len.to_string())
        .arg(u8::from(case.skip_hash).to_string())
        .arg(u8::from(case.trailer == Trailer::Write).to_string())
        .args(case.ops.iter().map(|op| op.arg()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), &case.data).unwrap();
    let out = child.wait_with_output().unwrap();
    match out.status.code() {
        Some(0) => Ok(String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(String::from)
            .collect()),
        Some(128) => Err(String::from_utf8(out.stderr).unwrap()),
        status => panic!("{}: C probe exited with {status:?}", case.name),
    }
}

#[maybe_async::maybe_async]
async fn run_rust(case: &Case, path: &Path) -> Outcome {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .unwrap();
    #[cfg(not(feature = "sync"))]
    let file = File::from_std(file);
    let options = HashFileOptions {
        buffer_len: case.buffer_len,
        skip_hash: case.skip_hash,
    };
    let mut hashfile =
        HashFile::with_options(case.algo, file, path.display().to_string(), &options);
    let mut lines = Vec::new();
    let mut pos = 0;
    let mut checkpoint = None;
    for &op in &case.ops {
        let step = match op {
            Op::Write(n) => {
                pos += n;
                hashfile.write(&case.data[pos - n..pos]).await
            }
            Op::U8(v) => hashfile.write_u8(v).await,
            Op::Be32(v) => hashfile.write_be32(v).await,
            Op::Be64(v) => hashfile.write_be64(v).await,
            Op::CrcBegin => {
                hashfile.crc32_begin();
                Ok(())
            }
            Op::CrcEnd => {
                lines.push(format!("crc {:08x}", hashfile.crc32_end()));
                Ok(())
            }
            Op::Checkpoint => hashfile.checkpoint().await.map(|c| checkpoint = Some(c)),
            Op::Truncate => {
                hashfile
                    .truncate(checkpoint.as_ref().expect("checkpoint first"))
                    .await
            }
            Op::Flush => hashfile.flush().await,
            Op::Total => {
                lines.push(format!("total {}", hashfile.total()));
                Ok(())
            }
        };
        step.map_err(|e| e.to_string())?;
    }
    let (hash, file) = hashfile
        .finalize(case.trailer)
        .await
        .map_err(|e| e.to_string())?;
    inkwell::tempfile::File::sync_all(&file).await.unwrap();
    drop(file);
    lines.push(format!("hash {}", hex(hash.as_bytes())));
    assert_eq!(hash.hash_algo(), Some(case.algo));
    Ok(lines)
}

/// Runs the script in check mode against `path`.
#[maybe_async::maybe_async]
async fn run_rust_check(case: &Case, path: &Path) -> Outcome {
    let mut hashfile = HashFile::check(case.algo, path)
        .await
        .map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    let mut pos = 0;
    for &op in &case.ops {
        let step = match op {
            Op::Write(n) => {
                pos += n;
                hashfile.write(&case.data[pos - n..pos]).await
            }
            Op::U8(v) => hashfile.write_u8(v).await,
            Op::Be32(v) => hashfile.write_be32(v).await,
            Op::Be64(v) => hashfile.write_be64(v).await,
            Op::CrcBegin => {
                hashfile.crc32_begin();
                Ok(())
            }
            Op::CrcEnd => {
                lines.push(format!("crc {:08x}", hashfile.crc32_end()));
                Ok(())
            }
            Op::Flush => hashfile.flush().await,
            Op::Total => {
                lines.push(format!("total {}", hashfile.total()));
                Ok(())
            }
            Op::Checkpoint | Op::Truncate => panic!("{}: no checkpoints in check mode", case.name),
        };
        step.map_err(|e| e.to_string())?;
    }
    let (hash, _) = hashfile
        .finalize(case.trailer)
        .await
        .map_err(|e| e.to_string())?;
    lines.push(format!("hash {}", hex(hash.as_bytes())));
    Ok(lines)
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(if cfg!(feature = "sync") {
            "csum-file-sync"
        } else {
            "csum-file-async"
        })
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes of random sizes around `buffer_len`, with CRCs, flushes and
/// fixed-width integers mixed in.
fn random_ops(rng: &mut Rng, buffer_len: usize, count: usize) -> (Vec<Op>, usize) {
    let mut data_len = 0;
    let mut crc_open = false;
    let ops = (0..count)
        .map(|_| match rng.below(12) {
            0 => Op::U8(rng.below(256) as u8),
            1 => Op::Be32(rng.below(1 << 31) as u32),
            2 => Op::Be64(rng.below(1 << 40) as u64 * 977),
            3 => Op::Flush,
            4 => Op::Total,
            5 if !crc_open => {
                crc_open = true;
                Op::CrcBegin
            }
            5 => {
                crc_open = false;
                Op::CrcEnd
            }
            pick => {
                let n = match pick {
                    6 => buffer_len,
                    7 => buffer_len + 1 + rng.below(buffer_len),
                    8 => 3 * buffer_len,
                    _ => rng.below(buffer_len + 1),
                };
                data_len += n;
                Op::Write(n)
            }
        })
        .collect();
    (ops, data_len)
}

fn cases() -> Vec<Case> {
    let mut rng = Rng::new(0x9e37_79b9_7f4a_7c15);
    let mut cases = Vec::new();
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        for buffer_len in [1, 7, 64, 4096, 0] {
            for (skip_hash, trailer) in [
                (false, Trailer::Write),
                (false, Trailer::Omit),
                (true, Trailer::Write),
            ] {
                let effective = if buffer_len == 0 { 1 << 17 } else { buffer_len };
                let count = if effective > 4096 { 12 } else { 60 };
                let (mut ops, data_len) = random_ops(&mut rng, effective, count);
                ops.push(Op::Total);
                cases.push(Case {
                    name: format!("{}-{buffer_len}-{skip_hash}-{trailer:?}", algo.name()),
                    algo,
                    buffer_len,
                    skip_hash,
                    trailer,
                    ops,
                    data: rng.bytes(data_len),
                });
            }
        }
    }
    cases
}

fn checkpoint_case(algo: HashAlgo, buffer_len: usize) -> Case {
    let mut rng = Rng::new(0x1234_5678_9abc_def1);
    let ops = vec![
        Op::Write(100),
        Op::Checkpoint,
        Op::CrcBegin,
        Op::Write(37),
        Op::Be32(0xdead_beef),
        Op::Total,
        Op::Truncate,
        Op::Total,
        Op::Write(50),
        Op::CrcEnd,
        Op::Checkpoint,
        Op::Write(5),
        Op::Truncate,
        Op::Truncate,
        Op::Write(3),
        Op::Total,
    ];
    Case {
        name: format!("checkpoint-{}-{buffer_len}", algo.name()),
        algo,
        buffer_len,
        skip_hash: false,
        trailer: Trailer::Write,
        ops,
        data: rng.bytes(195),
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn writes_match_c() {
    let dir = scratch("writes");
    for case in cases() {
        let c_path = dir.join(format!("{}.c", case.name));
        let rust_path = dir.join(format!("{}.rs", case.name));
        let c = run_c(&case, c_path.to_str().unwrap());
        let rust = run_rust(&case, &rust_path).await;
        assert_eq!(rust, c, "{}", case.name);
        assert_eq!(
            std::fs::read(&rust_path).unwrap(),
            std::fs::read(&c_path).unwrap(),
            "{}",
            case.name
        );
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn checkpoints_match_c() {
    let dir = scratch("checkpoints");
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        for buffer_len in [16, 64, 0] {
            let case = checkpoint_case(algo, buffer_len);
            let c_path = dir.join(format!("{}.c", case.name));
            let rust_path = dir.join(format!("{}.rs", case.name));
            let c = run_c(&case, c_path.to_str().unwrap());
            let rust = run_rust(&case, &rust_path).await;
            assert_eq!(rust, c, "{}", case.name);
            assert_eq!(
                std::fs::read(&rust_path).unwrap(),
                std::fs::read(&c_path).unwrap(),
                "{}",
                case.name
            );
        }
    }
}

#[maybe_async::test(feature = "sync", async(not(feature = "sync"), tokio::test))]
async fn check_mode_matches_c() {
    let dir = scratch("check");
    for case in cases()
        .into_iter()
        .filter(|c| c.trailer == Trailer::Write && !c.skip_hash)
    {
        let path = dir.join(format!("{}.pack", case.name));
        let written = run_rust(&case, &path).await.unwrap();
        let target = path.to_str().unwrap();
        let check_arg = format!("check:{target}");

        let same = run_rust_check(&case, &path).await;
        assert_eq!(same, run_c(&case, &check_arg), "{}", case.name);
        assert_eq!(same.unwrap(), written, "{}", case.name);

        let bytes = std::fs::read(&path).unwrap();
        let flipped = path.with_extension("flipped");
        let mut changed = bytes.clone();
        let at = changed.len() / 2;
        changed[at] ^= 0x40;
        std::fs::write(&flipped, &changed).unwrap();
        let short = path.with_extension("short");
        std::fs::write(&short, &bytes[..bytes.len() - 1]).unwrap();
        let long = path.with_extension("long");
        std::fs::write(&long, [&bytes[..], b"x"].concat()).unwrap();

        for variant in [&flipped, &short, &long] {
            let c = run_c(&case, &format!("check:{}", variant.display()));
            let rust = run_rust_check(&case, variant).await;
            assert!(
                c.is_err(),
                "{}: C accepted {}",
                case.name,
                variant.display()
            );
            assert_eq!(rust, c, "{} against {}", case.name, variant.display());
        }
    }
}

#[test]
fn checksum_valid_matches_c() {
    let dir = scratch("valid");
    let mut rng = Rng::new(0x5bd1_e995_0000_0001);
    for algo in [HashAlgo::Sha1, HashAlgo::Sha256] {
        let body = rng.bytes(1000);
        let mut ctx = inkwell::hash::HashCtx::new(algo);
        ctx.update(&body);
        let good = [&body[..], ctx.finalize().as_bytes()].concat();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        let only_hash = good[good.len() - algo.rawsz()..].to_vec();
        let mut empty = inkwell::hash::HashCtx::new(algo);
        empty.update(b"");
        let empty_body = empty.finalize().as_bytes().to_vec();
        for (name, data) in [
            ("good", good),
            ("bad", bad),
            ("only_hash", only_hash),
            ("empty_body", empty_body),
            ("short", vec![0; algo.rawsz() - 1]),
            ("empty", Vec::new()),
        ] {
            let path = dir.join(format!("{}-{name}", algo.name()));
            std::fs::write(&path, &data).unwrap();
            let out = Command::new(c_binary())
                .args(["valid", &algo_arg(algo), path.to_str().unwrap()])
                .output()
                .unwrap();
            let c = String::from_utf8(out.stdout).unwrap();
            let rust = if checksum_valid(algo, &data).is_some() {
                "1\n"
            } else {
                "0\n"
            };
            assert_eq!(rust, c, "{} {name}", algo.name());
        }
    }
}
