//! Git delta creation, matching `git/diff-delta.c` byte for byte.

mod common;

use common::{Rng, git_dir};
use inkwell::diff::{DeltaIndex, delta, patch};
use layout_check::{Probe, c_string};

/// A `die` stub for the overflow checks in `git-compat-util.h`, then
/// `probe_delta(..., 0)` is the size of git's delta, `probe_delta(..., 1)`
/// its [`fnv`] hash, and -1 means git made no delta.
const PROBE_DELTA: &str = "NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

static long long probe_delta(const unsigned char *src, size_t src_len,
		const unsigned char *trg, size_t trg_len, size_t max_size, int hash)
{
	size_t size, i;
	unsigned long long h = 14695981039346656037ULL;
	unsigned char *delta = diff_delta(src, src_len, trg, trg_len, &size, max_size);

	if (!delta)
		return -1;
	for (i = 0; i < size; i++)
		h = (h ^ delta[i]) * 1099511628211ULL;
	free(delta);
	return hash ? (long long)(h >> 1) : (long long)size;
}";

/// FNV-1a of `bytes`, shifted to fit a signed `long long`.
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
    let mut rng = Rng::new(0x9e37_79b9_7f4a_7c15);
    let text = rng.text(400);
    let big = rng.text(3000);
    let bin = rng.bytes(3000);
    let period = b"0123456789abcdef".repeat(500);
    let alternating = [[b'a'; 16], [b'b'; 16]].concat().repeat(300);
    let mid = big.len() / 2;
    let mut seeded = Rng::new(11);
    let overshoot = seeded.text(200);
    let overshoot_trg = seeded.edit(&overshoot, 4);
    let tail = rng.bytes(200);
    let culled = [&alternating[..], &tail].concat();
    let culled_trg = culled[culled.len() - 3000..].to_vec();
    let run = rng.bytes(6000);
    let mut near_miss = run[..4112].to_vec();
    near_miss[4111] ^= 1;
    let good_enough = [&near_miss[..], &run].concat();

    let case = |name, src: &[u8], trg: Vec<u8>| Case {
        name,
        src: src.to_vec(),
        trg,
    };
    vec![
        case("overshoot", &overshoot, overshoot_trg),
        case("empty_src", b"", b"abc".to_vec()),
        case("empty_trg", b"abc", Vec::new()),
        case("one_byte", b"x", b"x".to_vec()),
        case("short", b"hello world", b"hello there world".to_vec()),
        case("short_target", &text, text[..10].to_vec()),
        case(
            "window",
            &text[..33],
            [&text[..20], b"!", &text[20..33]].concat(),
        ),
        case("text_edit", &text, rng.edit(&text, 8)),
        case("text_rewrite", &text, rng.edit(&text, 3)),
        case("unrelated", &text, rng.text(400)),
        case(
            "big_copy",
            &big,
            [&big[..mid], b"new line\n", &big[mid..]].concat(),
        ),
        case("big_edit", &big, rng.edit(&big, 50)),
        case(
            "period",
            &period,
            [&period[..3000], b"x", &period[3000..]].concat(),
        ),
        case(
            "alternating",
            &alternating,
            [&alternating[..1000], b"xyz", &alternating[1000..]].concat(),
        ),
        case("culled", &culled, culled_trg),
        case("good_enough", &good_enough, run.clone()),
        case(
            "binary_edit",
            &bin,
            bin.iter()
                .map(|&b| if rng.below(100) == 0 { b ^ 0x5a } else { b })
                .collect(),
        ),
        case("binary_unrelated", &bin, rng.bytes(3000)),
    ]
}

#[test]
fn deltas_rebuild_the_target() {
    for Case { name, src, trg } in cases() {
        match delta(&src, &trg, None) {
            Some(created) => assert_eq!(
                patch(&src, &created).as_deref(),
                Some(trg.as_slice()),
                "{name}"
            ),
            None => assert!(src.is_empty() || trg.is_empty(), "{name}: no delta"),
        }
    }
}

#[test]
fn index_is_reusable() {
    let mut rng = Rng::new(7);
    let src = rng.text(200);
    let index = DeltaIndex::new(&src).expect("index");
    assert!(index.mem_size() > 0);
    (0..4).map(|_| rng.edit(&src, 5)).for_each(|trg| {
        assert_eq!(index.create_delta(&trg, None), delta(&src, &trg, None));
    });
}

#[test]
fn max_size_limits_the_delta() {
    let mut rng = Rng::new(11);
    let src = rng.text(200);
    let trg = rng.edit(&src, 4);
    let created = delta(&src, &trg, None).expect("delta");
    assert_eq!(delta(&src, &trg, Some(usize::MAX)), Some(created.clone()));
    assert_eq!(
        delta(&src, &trg, Some(created.len())),
        None,
        "like git, the limit applies before an insert merges into the next copy"
    );
    assert_eq!(delta(&src, &trg, Some(created.len() - 1)), None);
    assert_eq!(delta(&src, &trg, Some(0)), None);
}

#[test]
fn deltas_match_c() {
    let git = git_dir();
    let mut probe = Probe::new("diff_delta_probe");
    probe
        .include_dir(&git)
        .header("git-compat-util.h")
        .header("diff-delta.c")
        .prelude(PROBE_DELTA);

    for Case { name, src, trg } in cases() {
        probe
            .prelude(&format!(
                "static const unsigned char {name}_src[] = {};",
                c_string(&src)
            ))
            .prelude(&format!(
                "static const unsigned char {name}_trg[] = {};",
                c_string(&trg)
            ));
        let args = format!("{name}_src, {}, {name}_trg, {}", src.len(), trg.len());
        let limits = delta(&src, &trg, None)
            .map(|d| vec![0, d.len(), d.len() - 1])
            .unwrap_or_else(|| vec![0]);
        for max in limits {
            let rust = delta(&src, &trg, (max > 0).then_some(max));
            let size = rust.as_ref().map_or(-1, |d| d.len() as i128);
            let hash = rust.as_deref().map_or(-1, fnv);
            probe
                .constant(&format!("probe_delta({args}, {max}, 0)"), size)
                .constant(&format!("probe_delta({args}, {max}, 1)"), hash);
        }
    }

    probe.run();
}
