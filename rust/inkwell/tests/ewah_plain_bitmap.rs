//! `inkwell::ewah::Bitmap` and its conversions, checked against
//! `git/ewah/bitmap.c`.

mod common;

use common::ewah::{C_BUILD, C_STUBS, Op, Script, fnv, random_ops};
use common::{Rng, git_dir};
use inkwell::ewah::{Bitmap, EwahBitmap};
use layout_check::Probe;

/// `bbuild(ops, n)` runs a plain-bitmap script on `bitmap_new()`: pairs of
/// 1 (`bitmap_set`) or 2 (`bitmap_unset`) and a position. `trimmed` hashes
/// a bitmap's words up to the last non-zero one, since git's word count
/// depends on its growth policy.
///
/// * `bm(a, na, what)`: 0 `bitmap_popcount`, 1 `bitmap_is_empty`, 2 the
///   trimmed hash, then `bitmap_to_ewah`'s 3 buffer hash, 4 buffer size,
///   5 bit size and 6 marker position.
/// * `bget(a, na, pos)`: `bitmap_get`.
/// * `bpair(a, na, b, nb, what)`: 0 `bitmap_equals`, 1 `bitmap_is_subset`,
///   then the trimmed hash after 2 `bitmap_and_not` and 3 `bitmap_or`.
/// * `ebm(e, ne, b, nb, what)` with an EWAH script `e`: 0 the hash and
///   1 the word count of `ewah_to_bitmap`, 2 `ewah_bitmap_popcount`, 3 the
///   trimmed hash after `bitmap_or_ewah`, 4 `bitmap_equals_ewah`,
///   5 `ewah_bitmap_is_subset`.
const WRAPPERS: &str = "static struct bitmap *bbuild(const unsigned long long *ops, size_t n)
{
	struct bitmap *b = bitmap_new();
	size_t i;

	for (i = 0; i + 1 < n; i += 2) {
		if (ops[i] == 1)
			bitmap_set(b, ops[i + 1]);
		else
			bitmap_unset(b, ops[i + 1]);
	}
	return b;
}

static long long trimmed(struct bitmap *b)
{
	unsigned long long h = FNV_INIT;
	size_t i, len = b->word_alloc;

	while (len && !b->words[len - 1])
		len--;
	for (i = 0; i < len; i++)
		fnv_word(&h, b->words[i]);
	return fnv_result(h);
}

static long long bm(const unsigned long long *a, size_t na, int what)
{
	struct bitmap *b = bbuild(a, na);
	struct ewah_bitmap *e;
	unsigned long long h = FNV_INIT;
	long long r = 0;
	size_t i;

	switch (what) {
	case 0: r = bitmap_popcount(b); break;
	case 1: r = bitmap_is_empty(b); break;
	case 2: r = trimmed(b); break;
	default:
		e = bitmap_to_ewah(b);
		if (what == 3) {
			for (i = 0; i < e->buffer_size; i++)
				fnv_word(&h, e->buffer[i]);
			r = fnv_result(h);
		} else if (what == 4) {
			r = e->buffer_size;
		} else if (what == 5) {
			r = e->bit_size;
		} else {
			r = e->rlw - e->buffer;
		}
		ewah_free(e);
	}
	bitmap_free(b);
	return r;
}

static long long bget(const unsigned long long *a, size_t na, size_t pos)
{
	struct bitmap *b = bbuild(a, na);
	long long r = bitmap_get(b, pos);
	bitmap_free(b);
	return r;
}

static long long bpair(const unsigned long long *a, size_t na,
		const unsigned long long *b, size_t nb, int what)
{
	struct bitmap *x = bbuild(a, na), *y = bbuild(b, nb);
	long long r;

	switch (what) {
	case 0: r = bitmap_equals(x, y); break;
	case 1: r = bitmap_is_subset(x, y); break;
	case 2: bitmap_and_not(x, y); r = trimmed(x); break;
	default: bitmap_or(x, y); r = trimmed(x); break;
	}
	bitmap_free(x);
	bitmap_free(y);
	return r;
}

static long long ebm(const unsigned long long *e, size_t ne,
		const unsigned long long *b, size_t nb, int what)
{
	unsigned long long added = 0, h = FNV_INIT;
	struct ewah_bitmap *x = build(e, ne, &added);
	struct bitmap *y = bbuild(b, nb), *z;
	long long r;
	size_t i;

	switch (what) {
	case 0: case 1:
		z = ewah_to_bitmap(x);
		for (i = 0; i < z->word_alloc; i++)
			fnv_word(&h, z->words[i]);
		r = what ? (long long)z->word_alloc : fnv_result(h);
		bitmap_free(z);
		break;
	case 2: r = ewah_bitmap_popcount(x); break;
	case 3: bitmap_or_ewah(y, x); r = trimmed(y); break;
	case 4: r = bitmap_equals_ewah(y, x); break;
	default: r = ewah_bitmap_is_subset(x, y); break;
	}
	ewah_free(x);
	bitmap_free(y);
	return r;
}";

/// A plain-bitmap script: `(true, pos)` sets a bit, `(false, pos)` clears
/// it.
struct Plain {
    name: String,
    ops: Vec<(bool, usize)>,
    bitmap: Bitmap,
}

impl Plain {
    fn new(name: String, ops: Vec<(bool, usize)>) -> Self {
        let mut bitmap = Bitmap::new();
        ops.iter().for_each(|&(set, pos)| {
            if set {
                bitmap.set(pos)
            } else {
                bitmap.unset(pos)
            }
        });
        Plain { name, ops, bitmap }
    }

    fn c_array(&self) -> String {
        let words: Vec<String> = self
            .ops
            .iter()
            .flat_map(|&(set, pos)| [if set { 1 } else { 2 }, pos])
            .map(|w| format!("{w}ULL"))
            .collect();
        let words = if words.is_empty() {
            "0".to_owned()
        } else {
            words.join(", ")
        };
        format!(
            "static const unsigned long long {}[] = {{{words}}};",
            self.name
        )
    }

    fn c_args(&self) -> String {
        format!("{}, {}", self.name, 2 * self.ops.len())
    }
}

/// The hash of `words` up to the last non-zero one.
fn trimmed(words: &[u64]) -> i128 {
    let len = words.iter().rposition(|&w| w != 0).map_or(0, |i| i + 1);
    fnv(words[..len].iter().copied())
}

/// Plain scripts: random ones, and for each EWAH script one that sets the
/// same bits, one a subset and one a superset, so equality and subset
/// checks see both answers.
fn plains(rng: &mut Rng, ewahs: &[Script]) -> Vec<Plain> {
    let random = (0..60)
        .map(|_| {
            let n = rng.below(80);
            let span = [70, 300, 5000][rng.below(3)];
            (0..n)
                .map(|_| (rng.below(4) != 0, rng.below(span)))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let derived = ewahs.iter().flat_map(|s| {
        let ones: Vec<usize> = s.bitmap.ones().collect();
        let same: Vec<_> = ones.iter().map(|&p| (true, p)).collect();
        let subset: Vec<_> = ones.iter().step_by(2).map(|&p| (true, p)).collect();
        let superset: Vec<_> = same
            .iter()
            .copied()
            .chain([(true, rng.below(9000))])
            .collect();
        [same, subset, superset]
    });
    let fixed = [
        vec![],
        vec![(true, 0)],
        vec![(true, 64), (false, 64)],
        vec![(false, 100_000)],
    ];
    fixed
        .into_iter()
        .chain(random)
        .chain(derived.collect::<Vec<_>>())
        .enumerate()
        .map(|(i, ops)| Plain::new(format!("p{i}"), ops))
        .collect()
}

fn ewah_scripts(rng: &mut Rng) -> Vec<Script> {
    let fixed = vec![
        vec![],
        vec![Op::Empty(true, 3)],
        vec![Op::Set(5), Op::Empty(false, 2), Op::Add(9)],
    ];
    fixed
        .into_iter()
        .chain((0..40).map(|_| random_ops(rng, 20)))
        .enumerate()
        .map(|(i, ops)| Script::new(format!("e{i}"), ops))
        .collect()
}

#[test]
fn bits_set_and_clear_in_any_order() {
    let mut b = Bitmap::new();
    [500, 3, 64, 3].into_iter().for_each(|p| b.set(p));
    assert!(b.get(3) && b.get(64) && b.get(500) && !b.get(4) && !b.get(10_000));
    b.unset(3);
    b.unset(1_000_000);
    assert!(!b.get(3));
    assert_eq!(b.count_ones(), 2);
    assert_eq!(b.words().len(), 8);
}

#[test]
fn equality_ignores_trailing_zero_words() {
    let a = Bitmap::from_words(vec![5, 0, 0]);
    assert_eq!(a, Bitmap::from_words(vec![5]));
    assert_ne!(a, Bitmap::from_words(vec![5, 1]));
    assert_eq!(Bitmap::new(), Bitmap::from_words(vec![0; 4]));
    assert!(Bitmap::from_words(vec![0; 4]).is_empty());
}

#[test]
fn subset_means_subset() {
    let small = Bitmap::from_words(vec![0b0101]);
    let big = Bitmap::from_words(vec![0b0111, 8]);
    assert!(small.is_subset(&big));
    assert!(!big.is_subset(&small));
    assert!(Bitmap::new().is_subset(&small));
    assert!(small.to_ewah().is_subset_of(&big));
    assert!(!big.to_ewah().is_subset_of(&small));
}

#[test]
fn conversions_round_trip() {
    let mut rng = Rng::new(0xb17);
    for s in ewah_scripts(&mut rng) {
        let plain = s.bitmap.to_bitmap();
        assert_eq!(plain, s.bitmap);
        assert_eq!(plain.count_ones(), s.bitmap.count_ones());
        assert_eq!(
            plain.to_ewah().ones().collect::<Vec<_>>(),
            s.bitmap.ones().collect::<Vec<_>>()
        );
    }
    assert_eq!(Bitmap::new().to_ewah().bit_size(), 64);
}

#[test]
fn or_and_not() {
    let mut a = Bitmap::from_words(vec![0b0011]);
    a.or(&Bitmap::from_words(vec![0b0100, 1]));
    assert_eq!(a.words(), [0b0111, 1]);
    a.and_not(&Bitmap::from_words(vec![0b0001]));
    assert_eq!(a.words(), [0b0110, 1]);
    let mut e = EwahBitmap::new();
    e.set(200);
    a.or_ewah(&e);
    assert!(a.get(200) && a.get(1) && a.get(64));
}

#[test]
fn matches_c() {
    let git = git_dir();
    let mut probe = Probe::new("ewah_plain_probe");
    probe.include_dir(&git);
    for c in ["ewah_bitmap.c", "ewah_rlw.c", "bitmap.c", "ewah_io.c"] {
        probe.cflag(git.join("ewah").join(c).to_str().expect("UTF-8 path"));
    }
    probe
        .header("git-compat-util.h")
        .header("ewah/ewok.h")
        .prelude(C_STUBS)
        .prelude(C_BUILD)
        .prelude(WRAPPERS);

    let mut rng = Rng::new(0x9a1_b175);
    let ewahs = ewah_scripts(&mut rng);
    let plains = plains(&mut rng, &ewahs);
    ewahs.iter().for_each(|s| {
        probe.prelude(&s.c_array());
    });
    plains.iter().for_each(|p| {
        probe.prelude(&p.c_array());
    });

    for p in &plains {
        let b = &p.bitmap;
        let e = b.to_ewah();
        let args = p.c_args();
        probe
            .constant(&format!("bm({args}, 0)"), b.count_ones() as i128)
            .constant(&format!("bm({args}, 1)"), i128::from(b.is_empty()))
            .constant(&format!("bm({args}, 2)"), trimmed(b.words()))
            .constant(&format!("bm({args}, 3)"), fnv(e.buffer().iter().copied()))
            .constant(&format!("bm({args}, 4)"), e.buffer().len() as i128)
            .constant(&format!("bm({args}, 5)"), e.bit_size() as i128)
            .constant(&format!("bm({args}, 6)"), e.rlw_position() as i128);
        for pos in p
            .ops
            .iter()
            .take(5)
            .map(|&(_, pos)| pos)
            .chain([0, 63, 64, 99_999])
        {
            probe.constant(&format!("bget({args}, {pos})"), i128::from(b.get(pos)));
        }
    }

    for _ in 0..500 {
        let (x, y) = (
            &plains[rng.below(plains.len())],
            &plains[rng.below(plains.len())],
        );
        let args = format!("{}, {}", x.c_args(), y.c_args());
        let mut and_not = x.bitmap.clone();
        and_not.and_not(&y.bitmap);
        let mut or = x.bitmap.clone();
        or.or(&y.bitmap);
        probe
            .constant(
                &format!("bpair({args}, 0)"),
                i128::from(x.bitmap == y.bitmap),
            )
            .constant(
                &format!("bpair({args}, 1)"),
                i128::from(!x.bitmap.is_subset(&y.bitmap)),
            )
            .constant(&format!("bpair({args}, 2)"), trimmed(and_not.words()))
            .constant(&format!("bpair({args}, 3)"), trimmed(or.words()));
    }

    for (i, e) in ewahs.iter().enumerate() {
        let plain = e.bitmap.to_bitmap();
        let related = &plains[64 + 3 * i..64 + 3 * i + 3];
        let others = (0..4).map(|_| &plains[rng.below(plains.len())]);
        for p in related.iter().chain(others) {
            let args = format!("{}, {}", e.c_args(), p.c_args());
            let mut or = p.bitmap.clone();
            or.or_ewah(&e.bitmap);
            probe
                .constant(
                    &format!("ebm({args}, 0)"),
                    fnv(plain.words().iter().copied()),
                )
                .constant(&format!("ebm({args}, 1)"), plain.words().len() as i128)
                .constant(&format!("ebm({args}, 2)"), e.bitmap.count_ones() as i128)
                .constant(&format!("ebm({args}, 3)"), trimmed(or.words()))
                .constant(&format!("ebm({args}, 4)"), i128::from(p.bitmap == e.bitmap))
                .constant(
                    &format!("ebm({args}, 5)"),
                    i128::from(e.bitmap.is_subset_of(&p.bitmap)),
                );
        }
    }

    probe.run();
}
