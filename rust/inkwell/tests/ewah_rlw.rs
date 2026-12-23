//! `inkwell::ewah::ewah_rlw` and `EwahBitmap::xor`, checked against
//! `git/ewah/ewok_rlw.h`, `git/ewah/ewah_rlw.c` and `ewah_xor` in
//! `git/ewah/ewah_bitmap.c`.

mod common;

use common::ewah::{C_BUILD, C_STUBS, Op, Script, fnv, random_ops};
use common::{Rng, git_dir};
use inkwell::ewah::EwahBitmap;
use inkwell::ewah::ewah_rlw::*;
use layout_check::Probe;

/// `rw(w, v, what)` applies one `ewok_rlw.h` helper to the marker word `w`:
/// 0 `rlw_get_run_bit`, 1 `rlw_get_running_len`, 2 `rlw_get_literal_words`,
/// 3 `rlw_size`, then the word after 4 `rlw_set_run_bit(v)`,
/// 5 `rlw_xor_run_bit`, 6 `rlw_set_running_len(v)` and
/// 7 `rlw_set_literal_words(v)`, as a `long long`.
const WORD_WRAPPERS: &str =
    "static long long rw(unsigned long long word, unsigned long long v, int what)
{
	eword_t w = word;

	switch (what) {
	case 0: return rlw_get_run_bit(&w);
	case 1: return rlw_get_running_len(&w);
	case 2: return rlw_get_literal_words(&w);
	case 3: return rlw_size(&w);
	case 4: rlw_set_run_bit(&w, (int)v); break;
	case 5: rlw_xor_run_bit(&w); break;
	case 6: rlw_set_running_len(&w, v); break;
	case 7: rlw_set_literal_words(&w, v); break;
	}
	return (long long)w;
}";

/// A C `long long` holding `v`, as the probe prints it.
fn ll(v: u64) -> i128 {
    i128::from(v as i64)
}

fn words() -> Vec<u64> {
    let mut rng = Rng::new(0x0121);
    [
        0,
        1,
        u64::MAX,
        u64::MAX - 1,
        marker(true, RLW_LARGEST_RUNNING_COUNT),
    ]
    .into_iter()
    .chain((0..64).map(|b| 1u64 << b))
    .chain((0..200).map(|_| rng.below(usize::MAX) as u64))
    .collect()
}

#[test]
fn marker_fields_round_trip() {
    let mut w = marker(true, 7);
    set_literal_words(&mut w, 3);
    assert_eq!(
        (run_bit(w), running_len(w), literal_words(w), size(w)),
        (true, 7, 3, 10)
    );
    set_running_len(&mut w, RLW_LARGEST_RUNNING_COUNT + 2);
    assert_eq!(running_len(w), 1);
    assert_eq!(literal_words(w), 3);
    xor_run_bit(&mut w);
    assert!(!run_bit(w));
    set_literal_words(&mut w, RLW_LARGEST_LITERAL_COUNT);
    assert_eq!(literal_words(w), RLW_LARGEST_LITERAL_COUNT);
}

#[test]
fn word_helpers_match_c() {
    let mut probe = Probe::new("ewah_rlw_word_probe");
    probe
        .include_dir(git_dir())
        .header("git-compat-util.h")
        .header("ewah/ewok_rlw.h")
        .prelude(WORD_WRAPPERS)
        .constant("RLW_RUNNING_BITS", RLW_RUNNING_BITS)
        .constant("RLW_LITERAL_BITS", RLW_LITERAL_BITS)
        .constant("RLW_LARGEST_RUNNING_COUNT", ll(RLW_LARGEST_RUNNING_COUNT))
        .constant("RLW_LARGEST_LITERAL_COUNT", ll(RLW_LARGEST_LITERAL_COUNT));

    let all = words();
    for (i, &w) in all.iter().enumerate() {
        let v = all[(i * 7 + 3) % all.len()];
        let with = |f: fn(&mut u64, u64)| {
            let mut x = w;
            f(&mut x, v);
            ll(x)
        };
        probe
            .constant(&format!("rw({w}ULL, 0, 0)"), i128::from(run_bit(w)))
            .constant(&format!("rw({w}ULL, 0, 1)"), ll(running_len(w)))
            .constant(&format!("rw({w}ULL, 0, 2)"), ll(literal_words(w)))
            .constant(&format!("rw({w}ULL, 0, 3)"), ll(size(w)))
            .constant(
                &format!("rw({w}ULL, {}, 4)", v & 1),
                with(|x, v| set_run_bit(x, v & 1 == 1)),
            )
            .constant(&format!("rw({w}ULL, 0, 5)"), with(|x, _| xor_run_bit(x)))
            .constant(&format!("rw({w}ULL, {v}ULL, 6)"), with(set_running_len))
            .constant(&format!("rw({w}ULL, {v}ULL, 7)"), with(set_literal_words));
    }
    probe.run();
}

/// `ex(a, na, b, nb, what)` is `ewah_xor` of two scripts' bitmaps: 0 buffer
/// size, 1 bit size, 2 marker position, 3 hash of the buffer.
///
/// `dis(a, na, skip, max, negate, what)` discards `skip` words from an RLW
/// iterator, then discharges up to `max` words into a new bitmap: 0 the
/// count returned, 1 the new bitmap's buffer size, 2 its bit size, 3 the
/// hash of its buffer, then the iterator's 4 word size and 5 running length.
const ITERATOR_WRAPPERS: &str = "static long long describe(struct ewah_bitmap *out, int what)
{
	unsigned long long h = FNV_INIT;
	size_t i;

	switch (what) {
	case 0: return out->buffer_size;
	case 1: return out->bit_size;
	case 2: return out->rlw - out->buffer;
	}
	for (i = 0; i < out->buffer_size; i++)
		fnv_word(&h, out->buffer[i]);
	return fnv_result(h);
}

static long long ex(const unsigned long long *a, size_t na,
		const unsigned long long *b, size_t nb, int what)
{
	unsigned long long added = 0;
	struct ewah_bitmap *x = build(a, na, &added), *y = build(b, nb, &added);
	struct ewah_bitmap *out = ewah_new();
	long long r;

	ewah_xor(x, y, out);
	r = describe(out, what);
	ewah_free(x);
	ewah_free(y);
	ewah_free(out);
	return r;
}

static long long dis(const unsigned long long *a, size_t na, size_t skip,
		size_t max, int negate, int what)
{
	unsigned long long added = 0;
	struct ewah_bitmap *x = build(a, na, &added), *out = ewah_new();
	struct rlw_iterator it;
	long long r;

	rlwit_init(&it, x);
	rlwit_discard_first_words(&it, skip);
	r = rlwit_discharge(&it, out, max, negate);
	switch (what) {
	case 1: r = describe(out, 0); break;
	case 2: r = describe(out, 1); break;
	case 3: r = describe(out, 3); break;
	case 4: r = rlwit_word_size(&it); break;
	case 5: r = it.rlw.running_len; break;
	}
	ewah_free(x);
	ewah_free(out);
	return r;
}";

fn scripts() -> Vec<Script> {
    let mut rng = Rng::new(0x0e40_7a11);
    let fixed = vec![
        vec![],
        vec![Op::Empty(true, 5)],
        vec![Op::Empty(false, 5), Op::Add(3)],
        vec![Op::Add(1), Op::Add(2), Op::Empty(true, 2), Op::Add(4)],
        (0..130).map(Op::Set).collect(),
    ];
    fixed
        .into_iter()
        .chain((0..80).map(|_| random_ops(&mut rng, 30)))
        .enumerate()
        .map(|(i, ops)| Script::new(format!("x{i}"), ops))
        .collect()
}

/// `a` XOR `b`, decompressed: the shorter one counts as 0 past its end.
fn xor_words(a: &EwahBitmap, b: &EwahBitmap) -> Vec<u64> {
    let (a, b): (Vec<u64>, Vec<u64>) = (a.words().collect(), b.words().collect());
    (0..a.len().max(b.len()))
        .map(|k| a.get(k).copied().unwrap_or(0) ^ b.get(k).copied().unwrap_or(0))
        .collect()
}

#[test]
fn xor_is_bitwise() {
    let all = scripts();
    for a in &all {
        for b in all.iter().step_by(7) {
            let x = a.bitmap.xor(&b.bitmap);
            assert_eq!(
                x.words().collect::<Vec<_>>(),
                xor_words(&a.bitmap, &b.bitmap)
            );
            assert_eq!(x.bit_size(), a.bitmap.bit_size().max(b.bitmap.bit_size()));
            assert_eq!(x.xor(&b.bitmap).words().collect::<Vec<_>>(), {
                let mut w: Vec<u64> = a.bitmap.words().collect();
                w.resize(x.words().count(), 0);
                w
            });
        }
    }
}

#[test]
fn iterator_walks_groups() {
    let b = Script::new(
        "b",
        vec![
            Op::Empty(true, 3),
            Op::Add(5),
            Op::Add(6),
            Op::Empty(false, 2),
        ],
    )
    .bitmap;
    let mut it = RlwIterator::new(&b);
    assert_eq!(
        (it.running_len(), it.running_bit(), it.literals()),
        (3, true, &[5, 6][..])
    );
    it.discard_first_words(4);
    assert_eq!((it.running_len(), it.literals()), (0, &[6][..]));
    it.discard_first_words(1);
    assert_eq!(
        (it.running_len(), it.running_bit(), it.word_size()),
        (2, false, 2)
    );
    let mut out = EwahBitmap::new();
    assert_eq!(it.discharge(&mut out, 10, true), 2);
    assert_eq!(out.words().collect::<Vec<_>>(), [u64::MAX, u64::MAX]);
    assert_eq!(it.word_size(), 0);
}

#[test]
fn iterator_and_xor_match_c() {
    let git = git_dir();
    let mut probe = Probe::new("ewah_rlw_probe");
    probe.include_dir(&git);
    for c in ["ewah_bitmap.c", "ewah_rlw.c", "bitmap.c", "ewah_io.c"] {
        probe.cflag(git.join("ewah").join(c).to_str().expect("UTF-8 path"));
    }
    probe
        .header("git-compat-util.h")
        .header("ewah/ewok.h")
        .header("ewah/ewok_rlw.h")
        .prelude(C_STUBS)
        .prelude(C_BUILD)
        .prelude(ITERATOR_WRAPPERS);

    let all = scripts();
    for s in &all {
        probe.prelude(&s.c_array());
    }
    let describe = |b: &EwahBitmap| {
        [
            b.buffer().len() as i128,
            b.bit_size() as i128,
            b.rlw_position() as i128,
            fnv(b.buffer().iter().copied()),
        ]
    };

    let mut rng = Rng::new(0x0ab5);
    for _ in 0..600 {
        let (a, b) = (&all[rng.below(all.len())], &all[rng.below(all.len())]);
        let args = format!("{}, {}", a.c_args(), b.c_args());
        for (what, v) in describe(&a.bitmap.xor(&b.bitmap)).into_iter().enumerate() {
            probe.constant(&format!("ex({args}, {what})"), v);
        }
    }

    for s in &all {
        let total = s.bitmap.words().count();
        for _ in 0..6 {
            let skip = rng.below(total + 2);
            let max = rng.below(total + 2);
            let negate = rng.below(2) == 1;
            let mut it = RlwIterator::new(&s.bitmap);
            it.discard_first_words(skip);
            let mut out = EwahBitmap::new();
            let moved = it.discharge(&mut out, max, negate);
            let d = describe(&out);
            let args = format!("{}, {skip}, {max}, {}", s.c_args(), i32::from(negate));
            probe
                .constant(&format!("dis({args}, 0)"), moved as i128)
                .constant(&format!("dis({args}, 1)"), d[0])
                .constant(&format!("dis({args}, 2)"), d[1])
                .constant(&format!("dis({args}, 3)"), d[3])
                .constant(&format!("dis({args}, 4)"), it.word_size() as i128)
                .constant(&format!("dis({args}, 5)"), it.running_len() as i128);
        }
    }

    probe.run();
}
