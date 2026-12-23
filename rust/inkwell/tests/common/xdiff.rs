//! Running git's `xdiff/` next to `inkwell::xdiff`.
//!
//! A test writes a C `main` that reads one case per line of stdin and
//! prints one line of results. Byte strings travel as hex (`-` for empty),
//! so they can hold newlines. [`build`] compiles that `main` with [`PRELUDE`],
//! every `xdiff/*.c` file and git's `ctype.c`.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use inkwell::xdiff::utils::Emit;

use super::{Rng, git_dir};

/// Includes, allocator stubs, token and hex helpers, and an `xdemitcb_t`
/// that prints what it receives as [`Recorder`] does.
pub const PRELUDE: &str = r#"#include "xinclude.h"

NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

NORETURN void BUG_fl(const char *file UNUSED, int line UNUSED,
		     const char *fmt UNUSED, ...)
{
	abort();
}

void *xmalloc(size_t n)
{
	void *p = malloc(n ? n : 1);
	if (!p)
		abort();
	return p;
}

void *xcalloc(size_t n, size_t s)
{
	void *p = calloc(n ? n : 1, s ? s : 1);
	if (!p)
		abort();
	return p;
}

void *xrealloc(void *p, size_t n)
{
	p = realloc(p, n ? n : 1);
	if (!p)
		abort();
	return p;
}

/* The next space-separated token of *line, or NULL. */
static char *token(char **line)
{
	char *t;

	while (**line == ' ')
		(*line)++;
	if (!**line)
		return NULL;
	t = *line;
	while (**line && **line != ' ')
		(*line)++;
	if (**line)
		*(*line)++ = 0;
	return t;
}

static long num(char **line)
{
	return strtol(token(line), NULL, 10);
}

/* Decode a hex token ("-" is empty); the result is NUL-terminated. */
static char *unhex(char **line, size_t *len)
{
	char *t = token(line);
	size_t n = strcmp(t, "-") ? strlen(t) / 2 : 0, i;
	char *out = xmalloc(n + 1);

	for (i = 0; i < n; i++)
		sscanf(t + 2 * i, "%2hhx", (unsigned char *)&out[i]);
	out[n] = 0;
	*len = n;
	return out;
}

static void put_hex(const void *p, size_t n)
{
	const unsigned char *b = p;
	size_t i;

	if (!n)
		printf("-");
	for (i = 0; i < n; i++)
		printf("%02x", b[i]);
}

static int record_line(void *priv UNUSED, mmfile_t *mb, int nbuf)
{
	int i;

	printf(" L");
	for (i = 0; i < nbuf; i++) {
		printf(i ? "," : " ");
		put_hex(mb[i].ptr, mb[i].size);
	}
	return 0;
}

static int record_hunk(void *priv UNUSED, long ob, long on, long nb, long nn,
		       const char *func, long funclen)
{
	printf(" H %ld %ld %ld %ld ", ob, on, nb, nn);
	put_hex(func, funclen);
	return 0;
}

static char *next_line(void)
{
	static char *buf;
	static size_t cap;
	ssize_t n = getline(&buf, &cap, stdin);

	if (n < 0)
		return NULL;
	if (n && buf[n - 1] == '\n')
		buf[n - 1] = 0;
	return buf;
}
"#;

/// Hex for the C side: `-` for empty.
pub fn hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "-".to_owned();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compile `main` with [`PRELUDE`] and git's xdiff into `name`.
pub fn build(name: &str, main: &str) -> PathBuf {
    build_without(name, main, &[])
}

/// [`build`], leaving out the xdiff files in `skip`: a `main` that includes
/// one, to reach its static functions, must not link it again.
pub fn build_without(name: &str, main: &str, skip: &[&str]) -> PathBuf {
    let git = git_dir();
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let src = tmp.join(format!("{name}.c"));
    let bin = tmp.join(name);
    std::fs::write(&src, format!("{PRELUDE}\n{main}")).unwrap();
    let mut sources: Vec<PathBuf> = std::fs::read_dir(git.join("xdiff"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "c"))
        .filter(|p| !skip.iter().any(|s| p.file_name().is_some_and(|f| f == *s)))
        .collect();
    sources.sort();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    let out = Command::new(&cc)
        .arg("-DNO_GETTEXT")
        .arg(format!("-I{}", git.display()))
        .arg(format!("-I{}", git.join("xdiff").display()))
        .arg("-o")
        .arg(&bin)
        .arg(&src)
        .args(&sources)
        .arg(git.join("ctype.c"))
        .output()
        .unwrap_or_else(|e| panic!("failed to run {cc}: {e}"));
    assert!(
        out.status.success(),
        "{cc} failed to compile {name}:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    bin
}

/// Run `bin` with one case per line; returns one output line per case.
pub fn run(bin: &PathBuf, cases: &[String]) -> Vec<String> {
    let input: String = cases.iter().map(|c| format!("{c}\n")).collect();
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run xdiff probe");
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(out.status.success(), "{} failed", bin.display());
    let lines: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| l.trim_end().to_owned())
        .collect();
    assert_eq!(lines.len(), cases.len(), "one output line per case");
    lines
}

/// Compare each case's C and Rust output; panics listing the first
/// mismatches.
pub fn assert_same(cases: &[String], c: &[String], rust: &[String]) {
    let bad: Vec<String> = cases
        .iter()
        .zip(c.iter().zip(rust))
        .filter(|(_, (c, r))| c != r)
        .map(|(case, (c, r))| format!("{case}\n    C:    {c}\n    Rust: {r}"))
        .collect();
    assert!(
        bad.is_empty(),
        "{} of {} cases differ:\n{}",
        bad.len(),
        cases.len(),
        bad[..bad.len().min(10)].join("\n")
    );
}

/// An [`Emit`] that records what it gets in the C prelude's format.
#[derive(Default)]
pub struct Recorder {
    pub out: String,
    /// Report hunks with [`Emit::hunk`] (`out_hunk`) instead of formatted
    /// header lines.
    pub hunks: bool,
}

impl Emit for Recorder {
    type Error = ();

    fn line(&mut self, parts: &[&[u8]]) -> Result<(), ()> {
        let parts: Vec<String> = parts.iter().map(|p| hex(p)).collect();
        self.out.push_str(&format!(" L {}", parts.join(",")));
        Ok(())
    }

    fn hunk(&mut self, ob: i64, on: i64, nb: i64, nn: i64, func: &[u8]) -> Result<(), ()> {
        if !self.hunks {
            let header = {
                let mut header = Vec::new();
                let mut tmp = HeaderOnly(&mut header);
                let _ = Emit::hunk(&mut tmp, ob, on, nb, nn, func);
                header
            };
            return self.line(&[&header]);
        }
        self.out
            .push_str(&format!(" H {ob} {on} {nb} {nn} {}", hex(func)));
        Ok(())
    }
}

/// Uses the default [`Emit::hunk`] to format a header into a buffer.
struct HeaderOnly<'a>(&'a mut Vec<u8>);

impl Emit for HeaderOnly<'_> {
    type Error = ();

    fn line(&mut self, parts: &[&[u8]]) -> Result<(), ()> {
        parts.iter().for_each(|p| self.0.extend_from_slice(p));
        Ok(())
    }
}

/// Bytes from a hex token written by [`hex`].
pub fn unhex(t: &str) -> Vec<u8> {
    if t == "-" {
        return Vec::new();
    }
    (0..t.len() / 2)
        .map(|i| u8::from_str_radix(&t[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

/// A line drawn from a small pool, so that files share lines, some many
/// times, and some differ only in whitespace.
pub fn pool_line(rng: &mut Rng, pool: usize) -> Vec<u8> {
    const WORDS: &[&[u8]] = &[b"a", b"b", b"foo", b"{", b"}", b"return x;", b""];
    let mut l = WORDS[rng.below(pool.min(WORDS.len()))].to_vec();
    if rng.below(4) == 0 {
        l = [&b"\t"[..], &l].concat();
    }
    match rng.below(8) {
        0 => l.push(b' '),
        1 => l.push(b'\r'),
        2 => l.splice(0..0, *b"  ").for_each(drop),
        _ => {}
    }
    l.push(b'\n');
    l
}

/// Two files built from [`pool_line`]s: the second is the first with
/// lines removed, added and replaced, including blocks of new lines mixed
/// with pool lines, and either may lack its final newline.
pub fn file_pair(rng: &mut Rng, max_lines: usize) -> (Vec<u8>, Vec<u8>) {
    let pool = 2 + rng.below(6);
    let n = rng.below(max_lines + 1);
    let a: Vec<Vec<u8>> = (0..n).map(|_| pool_line(rng, pool)).collect();
    let rate = 1 + rng.below(4);
    let mut b = Vec::new();
    for line in &a {
        match rng.below(2 * rate + 4) {
            0 => {}
            1 => b.push(pool_line(rng, pool)),
            2 => {
                b.push(line.clone());
                b.push(pool_line(rng, pool));
            }
            3 if rng.below(3) == 0 => {
                for _ in 0..rng.below(30) {
                    if rng.below(3) == 0 {
                        b.push(pool_line(rng, pool));
                    } else {
                        b.push(format!("new {}\n", rng.below(1 << 20)).into_bytes());
                    }
                }
            }
            _ => b.push(line.clone()),
        }
    }
    let mut join = |lines: Vec<Vec<u8>>| {
        let mut f = lines.concat();
        if !f.is_empty() && rng.below(5) == 0 {
            f.pop();
        }
        f
    };
    (join(a), join(b))
}

/// Two files of numbered lines that each occur once, moved about,
/// dropped, added and sometimes repeated, among lines from a pool.
pub fn unique_pair(rng: &mut Rng, n: usize) -> (Vec<u8>, Vec<u8>) {
    let mut ids: Vec<usize> = (0..n).collect();
    let mut a = Vec::new();
    for &id in &ids {
        a.push(format!("u{id}\n").into_bytes());
        for _ in 0..rng.below(3) {
            a.push(pool_line(rng, 4));
        }
    }
    for _ in 0..rng.below(n / 3 + 1) {
        let i = rng.below(n.max(1));
        let j = (i + rng.below(8)).min(n.saturating_sub(1));
        ids.swap(i.min(n.saturating_sub(1)), j);
    }
    let mut b = Vec::new();
    for &id in &ids {
        match rng.below(10) {
            0 => {}
            1 => b.push(format!("u{}\n", n + rng.below(n + 1)).into_bytes()),
            2 => {
                b.push(format!("u{id}\n").into_bytes());
                b.push(format!("u{}\n", rng.below(n + 1)).into_bytes());
            }
            _ => b.push(format!("u{id}\n").into_bytes()),
        }
        for _ in 0..rng.below(3) {
            b.push(pool_line(rng, 4));
        }
    }
    (a.concat(), b.concat())
}
