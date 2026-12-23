//! `inkwell::ewah::ewah_rlw`, checked against `git/ewah/ewok_rlw.h`.

mod common;

use common::{Rng, git_dir};
use inkwell::ewah::ewah_rlw::*;
use layout_check::Probe;

/// `rw(w, v, what)` applies one `ewok_rlw.h` helper to the marker word `w`:
/// 0 `rlw_get_run_bit`, 1 `rlw_get_running_len`, 2 `rlw_get_literal_words`,
/// 3 `rlw_size`, then the word after 4 `rlw_set_run_bit(v)`,
/// 5 `rlw_xor_run_bit`, 6 `rlw_set_running_len(v)` and
/// 7 `rlw_set_literal_words(v)`, as a `long long`.
const WORD_WRAPPERS: &str = "static long long rw(unsigned long long word, unsigned long long v, int what)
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
    [0, 1, u64::MAX, u64::MAX - 1, marker(true, RLW_LARGEST_RUNNING_COUNT)]
        .into_iter()
        .chain((0..64).map(|b| 1u64 << b))
        .chain((0..200).map(|_| rng.below(usize::MAX) as u64))
        .collect()
}

#[test]
fn marker_fields_round_trip() {
    let mut w = marker(true, 7);
    set_literal_words(&mut w, 3);
    assert_eq!((run_bit(w), running_len(w), literal_words(w), size(w)), (true, 7, 3, 10));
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
            .constant(&format!("rw({w}ULL, {}, 4)", v & 1), with(|x, v| set_run_bit(x, v & 1 == 1)))
            .constant(&format!("rw({w}ULL, 0, 5)"), with(|x, _| xor_run_bit(x)))
            .constant(&format!("rw({w}ULL, {v}ULL, 6)"), with(set_running_len))
            .constant(&format!("rw({w}ULL, {v}ULL, 7)"), with(set_literal_words));
    }
    probe.run();
}
