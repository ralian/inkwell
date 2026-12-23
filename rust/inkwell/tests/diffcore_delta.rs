//! Git change counting, matching `git/diffcore-delta.c`.

mod common;

use common::{Rng, git_dir};
use inkwell::diffcore_delta::{Changes, SpanCounts, count_changes};
use layout_check::{Probe, c_string};

/// Stubs for `die` and the two git functions `diffcore-delta.c` calls, then
/// `probe_count(..., 0)` is `src_copied` and `probe_count(..., 1)` is
/// `literal_added`.
const PROBE_COUNT: &str = "NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

void *xmalloc(size_t size)
{
	return malloc(size);
}

int diff_filespec_is_binary(struct repository *r UNUSED, struct diff_filespec *one)
{
	return one->is_binary;
}

static long long probe_count(const char *src, size_t src_len, int src_binary,
		const char *dst, size_t dst_len, int dst_binary, int literal)
{
	struct diff_filespec one = { 0 }, two = { 0 };
	unsigned long src_copied, literal_added;

	one.data = (void *)src;
	one.size = src_len;
	one.is_binary = src_binary;
	two.data = (void *)dst;
	two.size = dst_len;
	two.is_binary = dst_binary;
	diffcore_count_changes(NULL, &one, &two, NULL, NULL, &src_copied, &literal_added);
	return literal ? literal_added : src_copied;
}";

struct Case {
    name: &'static str,
    src: Vec<u8>,
    dst: Vec<u8>,
}

fn crlf(text: &[u8]) -> Vec<u8> {
    text.split_inclusive(|&c| c == b'\n')
        .flat_map(|line| [line.strip_suffix(b"\n").unwrap_or(line), b"\r\n"].concat())
        .collect()
}

fn cases() -> Vec<Case> {
    let mut rng = Rng::new(0x2545_f491_4f6c_dd1d);
    let text = rng.text(300);
    let bin = rng.bytes(4000);
    let long_lines = [
        b"x".repeat(63),
        b"y".repeat(64),
        b"z".repeat(65),
        b"w".repeat(200),
    ]
    .join(&b'\n');

    let case = |name, src: &[u8], dst: Vec<u8>| Case {
        name,
        src: src.to_vec(),
        dst,
    };
    vec![
        case("empty", b"", Vec::new()),
        case("added", b"", text.clone()),
        case("deleted", &text, Vec::new()),
        case("same", &text, text.clone()),
        case("edit", &text, rng.edit(&text, 6)),
        case("rewrite", &text, rng.edit(&text, 2)),
        case("unrelated", &text, rng.text(300)),
        case("crlf", &text, crlf(&text)),
        case("stray_cr", b"a\rb\r\r\nc\r", b"a\rb\r\nc\n".to_vec()),
        case(
            "long_lines",
            &long_lines,
            [&long_lines[..100], &long_lines[101..]].concat(),
        ),
        case("no_newline", &text[..text.len() - 1], text.clone()),
        case(
            "binary",
            &bin,
            bin.iter()
                .map(|&b| if rng.below(50) == 0 { b'\n' } else { b })
                .collect(),
        ),
    ]
}

#[test]
fn identical_buffers_are_all_copied() {
    let text = Rng::new(3).text(50);
    let counts = SpanCounts::new(&text, true);
    let changes = count_changes(&counts, &counts);
    assert_eq!(
        changes,
        Changes {
            src_copied: text.len(),
            literal_added: 0
        }
    );
}

#[test]
fn text_ignores_the_cr_of_crlf() {
    let text = Rng::new(5).text(50);
    let lf = SpanCounts::new(&text, true);
    assert_eq!(SpanCounts::new(&crlf(&text), true), lf);
    assert_ne!(SpanCounts::new(&crlf(&text), false), lf);
}

#[test]
fn counts_match_c() {
    let git = git_dir();
    let mut probe = Probe::new("diffcore_delta_probe");
    probe
        .include_dir(&git)
        .header("git-compat-util.h")
        .header("diffcore-delta.c")
        .prelude(PROBE_COUNT);

    for Case { name, src, dst } in cases() {
        probe
            .prelude(&format!(
                "static const char {name}_src[] = {};",
                c_string(&src)
            ))
            .prelude(&format!(
                "static const char {name}_dst[] = {};",
                c_string(&dst)
            ));
        for (src_text, dst_text) in [(true, true), (false, false), (true, false)] {
            let changes = count_changes(
                &SpanCounts::new(&src, src_text),
                &SpanCounts::new(&dst, dst_text),
            );
            let args = format!(
                "{name}_src, {}, {}, {name}_dst, {}, {}",
                src.len(),
                u8::from(!src_text),
                dst.len(),
                u8::from(!dst_text)
            );
            probe
                .constant(
                    &format!("probe_count({args}, 0)"),
                    changes.src_copied as i128,
                )
                .constant(
                    &format!("probe_count({args}, 1)"),
                    changes.literal_added as i128,
                );
        }
    }

    probe.run();
}
