//! `inkwell::ewah::EwahBitmap`, checked against `git/ewah/ewah_bitmap.c`.

mod common;

use common::ewah::{C_BUILD, C_STUBS, Op, Script, fnv, random_ops};
use common::{Rng, git_dir};
use inkwell::ewah::ewah_bitmap::or_words;
use inkwell::ewah::ewah_rlw::{RLW_LARGEST_RUNNING_COUNT, literal_words, run_bit, running_len};
use inkwell::ewah::{BITS_IN_EWORD, EwahBitmap};
use layout_check::Probe;

/// `ew(ops, n, what)` builds a C bitmap from a script and returns, by
/// `what`: 0 buffer size, 1 bit size, 2 marker position, 3 hash of the
/// buffer, 4 hash and 5 count of the iterated words, 6 hash and 7 count of
/// the positions from `ewah_each_bit`, 8 `ewah_checksum`, 9 the sum of the
/// `ewah_add` and `ewah_add_empty_words` results.
///
/// `ewor(ops, ns, k, what)` ORs `k` scripts' bitmaps with
/// `ewah_or_iterator`: 0 hash and 1 count of the words.
const WRAPPERS: &str = "struct acc {
	unsigned long long h, count;
};

static void each_cb(size_t pos, void *payload)
{
	struct acc *a = payload;
	fnv_word(&a->h, pos);
	a->count++;
}

static long long ew(const unsigned long long *ops, size_t n, int what)
{
	unsigned long long added = 0;
	eword_t w;
	struct ewah_bitmap *b = build(ops, n, &added);
	struct ewah_iterator it;
	struct acc a = { FNV_INIT, 0 };
	size_t i;
	long long r = 0;

	switch (what) {
	case 0: r = b->buffer_size; break;
	case 1: r = b->bit_size; break;
	case 2: r = b->rlw - b->buffer; break;
	case 3:
		for (i = 0; i < b->buffer_size; i++)
			fnv_word(&a.h, b->buffer[i]);
		r = fnv_result(a.h);
		break;
	case 4: case 5:
		ewah_iterator_init(&it, b);
		while (ewah_iterator_next(&w, &it)) {
			fnv_word(&a.h, w);
			a.count++;
		}
		r = what == 4 ? fnv_result(a.h) : (long long)a.count;
		break;
	case 6: case 7:
		ewah_each_bit(b, each_cb, &a);
		r = what == 6 ? fnv_result(a.h) : (long long)a.count;
		break;
	case 8: r = ewah_checksum(b); break;
	case 9: r = added; break;
	}
	ewah_free(b);
	return r;
}

static long long ewor(const unsigned long long *const *ops, const size_t *ns, size_t k, int what)
{
	struct ewah_bitmap *bitmaps[8];
	struct ewah_or_iterator it;
	unsigned long long added = 0, h = FNV_INIT, count = 0;
	eword_t w;
	size_t i;

	for (i = 0; i < k; i++)
		bitmaps[i] = build(ops[i], ns[i], &added);
	ewah_or_iterator_init(&it, bitmaps, k);
	while (ewah_or_iterator_next(&w, &it)) {
		fnv_word(&h, w);
		count++;
	}
	ewah_or_iterator_release(&it);
	for (i = 0; i < k; i++)
		ewah_free(bitmaps[i]);
	return what ? (long long)count : fnv_result(h);
}";

fn bitmap(ops: &[Op]) -> EwahBitmap {
    Script::new("unused", ops.to_vec()).bitmap
}

#[test]
fn set_bits_come_back_in_order() {
    let positions = [1, 76, 77, 128, 129, 1000, 87_128_001];
    let b = bitmap(&positions.map(Op::Set));
    assert_eq!(b.ones().collect::<Vec<_>>(), positions);
    assert_eq!(b.bit_size(), 87_128_002);
}

#[test]
fn set_rejects_earlier_bits() {
    let mut b = bitmap(&[Op::Set(76)]);
    let before = b.clone();
    assert_eq!(b.set(25), None);
    assert_eq!(b.set(76), None);
    assert_eq!(b, before);
    assert_eq!(b.set(77), Some(()));
}

#[test]
fn a_full_word_of_ones_becomes_a_run() {
    let b = bitmap(&(0..64).map(Op::Set).collect::<Vec<_>>());
    assert_eq!(b.buffer().len(), 1);
    assert!(run_bit(b.buffer()[0]));
    assert_eq!(running_len(b.buffer()[0]), 1);
    assert_eq!(b.words().collect::<Vec<_>>(), [u64::MAX]);
}

#[test]
fn long_runs_split_across_markers() {
    let n = 2 * RLW_LARGEST_RUNNING_COUNT as usize + 5;
    let mut b = EwahBitmap::new();
    assert_eq!(b.add_empty_words(true, n), 2);
    assert_eq!(b.bit_size(), n * BITS_IN_EWORD);
    let runs: Vec<_> = b
        .buffer()
        .iter()
        .map(|&w| (run_bit(w), running_len(w), literal_words(w)))
        .collect();
    assert_eq!(
        runs,
        [
            (true, RLW_LARGEST_RUNNING_COUNT, 0),
            (true, RLW_LARGEST_RUNNING_COUNT, 0),
            (true, 5, 0)
        ]
    );
    assert_eq!(b.rlw_position(), 2);
}

#[test]
fn words_match_the_bits() {
    let mut rng = Rng::new(0xe0a1);
    for _ in 0..200 {
        let b = bitmap(&random_ops(&mut rng, 30));
        let words: Vec<u64> = b.words().collect();
        let from_words: Vec<usize> = words
            .iter()
            .enumerate()
            .flat_map(|(i, &w)| {
                (0..64)
                    .filter(move |k| w >> k & 1 == 1)
                    .map(move |k| i * 64 + k)
            })
            .collect();
        assert_eq!(b.ones().collect::<Vec<_>>(), from_words);
        assert_eq!(words.len(), b.bit_size().div_ceil(64));
    }
}

#[test]
fn or_words_combines_and_pads() {
    let a = bitmap(&[Op::Add(0b01), Op::Add(1)]);
    let b = bitmap(&[Op::Add(0b10)]);
    assert_eq!(or_words(&[&a, &b]).collect::<Vec<_>>(), [0b11, 1]);
    assert_eq!(or_words(&[]).count(), 0);
}

#[test]
fn clear_empties() {
    let mut b = bitmap(&[Op::Set(300), Op::Add(7)]);
    b.clear();
    assert_eq!(b, EwahBitmap::new());
}

/// Hand-written scripts for edge cases, then random ones.
fn scripts() -> Vec<Script> {
    let mut rng = Rng::new(0x0e3a_b175);
    let fixed: Vec<Vec<Op>> = vec![
        vec![],
        vec![Op::Set(0)],
        vec![Op::Set(63), Op::Set(64)],
        (0..64).map(Op::Set).collect(),
        (0..200).map(Op::Set).collect(),
        vec![Op::Empty(true, 3), Op::Set(200)],
        vec![Op::Empty(true, 3), Op::Set(260)],
        vec![Op::Add(u64::MAX), Op::Add(0), Op::Add(5), Op::Add(u64::MAX)],
        vec![Op::Dirty(false, vec![0, u64::MAX, 9]), Op::Set(500)],
        vec![
            Op::Dirty(true, vec![0, u64::MAX, 9]),
            Op::Empty(false, 0),
            Op::Add(0),
        ],
        vec![Op::Empty(false, 0), Op::Empty(true, 0), Op::Set(1)],
    ];
    fixed
        .into_iter()
        .chain((0..150).map(|_| random_ops(&mut rng, 40)))
        .enumerate()
        .map(|(i, ops)| Script::new(format!("s{i}"), ops))
        .collect()
}

/// Scripts with runs too long to decompress: only their structure is
/// compared.
fn huge_scripts() -> Vec<Script> {
    let max = RLW_LARGEST_RUNNING_COUNT as usize;
    [
        vec![Op::Empty(true, 2 * max + 5)],
        vec![
            Op::Empty(false, max),
            Op::Empty(false, 1),
            Op::Set(64 * (max + 3)),
        ],
        vec![
            Op::Set(3),
            Op::Empty(true, max + 1),
            Op::Add(1),
            Op::Empty(true, max - 1),
        ],
        vec![
            Op::Empty(true, max - 1),
            Op::Add(u64::MAX),
            Op::Add(u64::MAX),
        ],
    ]
    .into_iter()
    .enumerate()
    .map(|(i, ops)| Script::new(format!("h{i}"), ops))
    .collect()
}

#[test]
fn matches_c() {
    let git = git_dir();
    let mut probe = Probe::new("ewah_bitmap_probe");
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

    let structure = |probe: &mut Probe, s: &Script| {
        let b = &s.bitmap;
        let args = s.c_args();
        probe
            .prelude(&s.c_array())
            .constant(&format!("ew({args}, 0)"), b.buffer().len() as i128)
            .constant(&format!("ew({args}, 1)"), b.bit_size() as i128)
            .constant(&format!("ew({args}, 2)"), b.rlw_position() as i128)
            .constant(&format!("ew({args}, 3)"), fnv(b.buffer().iter().copied()))
            .constant(&format!("ew({args}, 8)"), b.checksum())
            .constant(&format!("ew({args}, 9)"), s.added as i128);
    };

    let scripts = scripts();
    for s in &scripts {
        structure(&mut probe, s);
        let b = &s.bitmap;
        let args = s.c_args();
        probe
            .constant(&format!("ew({args}, 4)"), fnv(b.words()))
            .constant(&format!("ew({args}, 5)"), b.words().count() as i128)
            .constant(&format!("ew({args}, 6)"), fnv(b.ones().map(|p| p as u64)))
            .constant(&format!("ew({args}, 7)"), b.ones().count() as i128);
    }
    for s in &huge_scripts() {
        structure(&mut probe, s);
    }

    let mut rng = Rng::new(0x0de5);
    for g in 0..40 {
        let group: Vec<&Script> = (0..1 + rng.below(5))
            .map(|_| &scripts[rng.below(scripts.len())])
            .collect();
        let names: Vec<&str> = group.iter().map(|s| s.name.as_str()).collect();
        let lens: Vec<String> = group
            .iter()
            .map(|s| s.c_args().rsplit(", ").next().unwrap().to_owned())
            .collect();
        probe
            .prelude(&format!(
                "static const unsigned long long *const or{g}_ops[] = {{{}}};",
                names.join(", ")
            ))
            .prelude(&format!(
                "static const size_t or{g}_ns[] = {{{}}};",
                lens.join(", ")
            ));
        let bitmaps: Vec<&EwahBitmap> = group.iter().map(|s| &s.bitmap).collect();
        let k = group.len();
        probe
            .constant(
                &format!("ewor(or{g}_ops, or{g}_ns, {k}, 0)"),
                fnv(or_words(&bitmaps)),
            )
            .constant(
                &format!("ewor(or{g}_ops, or{g}_ns, {k}, 1)"),
                or_words(&bitmaps).count() as i128,
            );
    }

    probe.run();
}
