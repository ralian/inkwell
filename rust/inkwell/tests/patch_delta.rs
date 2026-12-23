//! Git delta application, matching `git/patch-delta.c`.

mod common;

use common::{Rng, git_dir};
use inkwell::diff::{delta, patch};
use layout_check::{Probe, c_string};

/// A `die` and `error` stub, then `probe_patch(..., 0)` is the rebuilt size
/// or -1, and `probe_patch(..., 1)` is the FNV hash of the rebuilt bytes.
const PROBE_PATCH: &str = "#undef error
NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

int error(const char *err UNUSED, ...)
{
	return -1;
}

void *xmallocz(size_t size)
{
	void *p = malloc(size + 1);
	if (p)
		((char *)p)[size] = 0;
	return p;
}

static long long probe_patch(const unsigned char *src, size_t src_len,
		const unsigned char *delta, size_t delta_len, int hash)
{
	size_t size, i;
	unsigned long long h = 14695981039346656037ULL;
	unsigned char *out = patch_delta(src, src_len, delta, delta_len, &size);

	if (!out)
		return -1;
	for (i = 0; i < size; i++)
		h = (h ^ out[i]) * 1099511628211ULL;
	free(out);
	return hash ? (long long)(h >> 1) : (long long)size;
}";

fn fnv(bytes: &[u8]) -> i128 {
    let h = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    i128::from(h >> 1)
}

struct Case {
    name: &'static str,
    src: Vec<u8>,
    trg: Vec<u8>,
}

fn cases() -> Vec<Case> {
    let mut rng = Rng::new(0x243f_6a88_85a3_08d3);
    let text = rng.text(400);
    let big = rng.text(3000);
    let mid = big.len() / 2;
    let case = |name, src: &[u8], trg: Vec<u8>| Case {
        name,
        src: src.to_vec(),
        trg,
    };
    vec![
        case("short", b"hello world", b"hello there world".to_vec()),
        case("text_edit", &text, rng.edit(&text, 8)),
        case("unrelated", &text, rng.text(400)),
        case(
            "big_copy",
            &big,
            [&big[..mid], b"new line\n", &big[mid..]].concat(),
        ),
        case("binary", &rng.bytes(800), rng.bytes(800)),
    ]
}

#[test]
fn patch_rebuilds_created_deltas() {
    for Case { name, src, trg } in cases() {
        let created = delta(&src, &trg, None).expect(name);
        assert_eq!(
            patch(&src, &created).as_deref(),
            Some(trg.as_slice()),
            "{name}"
        );
    }
}

#[test]
fn reject_bad_deltas() {
    let src = b"hello world";
    let created = delta(src, b"hello there world", None).expect("delta");
    assert_eq!(patch(src, &created[..3]), None);
    assert_eq!(patch(b"other source", &created), None);
    let mut reserved = created.clone();
    reserved.push(0);
    assert_eq!(patch(src, &reserved), None);
    let mut truncated = created.clone();
    truncated.pop();
    assert_eq!(patch(src, &truncated), None);
}

#[test]
fn patches_match_c() {
    let git = git_dir();
    let mut probe = Probe::new("patch_delta_probe");
    probe
        .include_dir(&git)
        .header("git-compat-util.h")
        .header("patch-delta.c")
        .prelude(PROBE_PATCH);

    for Case { name, src, trg } in cases() {
        let created = delta(&src, &trg, None).expect(name);
        probe
            .prelude(&format!(
                "static const unsigned char {name}_src[] = {};",
                c_string(&src)
            ))
            .prelude(&format!(
                "static const unsigned char {name}_delta[] = {};",
                c_string(&created)
            ));
        let args = format!("{name}_src, {}, {name}_delta, {}", src.len(), created.len());
        let rust = patch(&src, &created);
        let size = rust.as_ref().map_or(-1, |d| d.len() as i128);
        let hash = rust.as_deref().map_or(-1, fnv);
        probe
            .constant(&format!("probe_patch({args}, 0)"), size)
            .constant(&format!("probe_patch({args}, 1)"), hash);
    }

    let src = b"hello world";
    let created = delta(src, b"hello there world", None).expect("delta");
    probe.prelude("static const unsigned char bad_src[] = \"hello world\";");
    for (name, bytes) in [
        ("short_delta", created[..3].to_vec()),
        ("truncated", created[..created.len() - 1].to_vec()),
        ("reserved", {
            let mut d = created.clone();
            d.push(0);
            d
        }),
    ] {
        probe.prelude(&format!(
            "static const unsigned char {name}_delta[] = {};",
            c_string(&bytes)
        ));
        let rust = patch(src, &bytes);
        probe.constant(
            &format!("probe_patch(bad_src, 11, {name}_delta, {}, 0)", bytes.len()),
            rust.as_ref().map_or(-1, |d| d.len() as i128),
        );
    }

    probe.run();
}
