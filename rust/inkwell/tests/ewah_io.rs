//! The on-disk form of `inkwell::ewah::EwahBitmap`, checked against
//! `git/ewah/ewah_io.c`.

mod common;

use common::ewah::{C_BUILD, C_STUBS, Op, Script, fnv, random_ops};
use common::{Rng, git_dir};
use inkwell::ewah::EwahBitmap;
use inkwell::ewah::ewah_rlw::{RLW_LARGEST_RUNNING_COUNT, marker};
use layout_check::{Probe, c_string};

/// `ser(ops, n, what)` serialises a script's bitmap with
/// `ewah_serialize_to`: 0 its return value, 1 the number of bytes written,
/// 2 their FNV-1a hash.
///
/// `rd(data, len, what)` reads `data` with `ewah_read_mmap` into a new
/// bitmap: 0 its return value, then the bitmap's 1 bit size, 2 word count,
/// 3 marker index and 4 buffer hash.
const WRAPPERS: &str = "struct sink {
	unsigned long long h, len;
};

static int sink_write(void *data, const void *buf, size_t len)
{
	struct sink *s = data;
	const unsigned char *p = buf;
	size_t i;

	for (i = 0; i < len; i++)
		s->h = (s->h ^ p[i]) * 1099511628211ULL;
	s->len += len;
	return len;
}

static long long ser(const unsigned long long *ops, size_t n, int what)
{
	unsigned long long added = 0;
	struct ewah_bitmap *b = build(ops, n, &added);
	struct sink s = { FNV_INIT, 0 };
	long long r = ewah_serialize_to(b, sink_write, &s);

	ewah_free(b);
	return what == 0 ? r : what == 1 ? (long long)s.len : fnv_result(s.h);
}

static long long rd(const char *data, size_t len, int what)
{
	struct ewah_bitmap *b = ewah_new();
	unsigned long long h = FNV_INIT;
	long long r = ewah_read_mmap(b, data, len);
	size_t i;

	if (r >= 0) {
		switch (what) {
		case 1: r = b->bit_size; break;
		case 2: r = b->buffer_size; break;
		case 3: r = b->rlw - b->buffer; break;
		case 4:
			for (i = 0; i < b->buffer_size; i++)
				fnv_word(&h, b->buffer[i]);
			r = fnv_result(h);
			break;
		}
	}
	ewah_free(b);
	return r;
}";

/// The FNV-1a hash of `bytes`, shifted to fit a `long long`.
fn fnv_bytes(bytes: &[u8]) -> i128 {
    let h = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    i128::from(h >> 1)
}

fn serialized(b: &EwahBitmap) -> Vec<u8> {
    let mut out = Vec::new();
    b.serialize_into(&mut out);
    out
}

fn scripts() -> Vec<Script> {
    let mut rng = Rng::new(0x5e71_a112);
    let max = RLW_LARGEST_RUNNING_COUNT as usize;
    let fixed = vec![
        vec![],
        vec![Op::Set(0)],
        vec![Op::Empty(true, 2 * max + 5)],
        vec![Op::Set(3), Op::Empty(false, max + 1), Op::Add(7)],
    ];
    fixed
        .into_iter()
        .chain((0..80).map(|_| random_ops(&mut rng, 30)))
        .enumerate()
        .map(|(i, ops)| Script::new(format!("w{i}"), ops))
        .collect()
}

#[test]
fn layout_is_big_endian() {
    let mut b = EwahBitmap::new();
    b.set(1);
    assert_eq!(
        serialized(&b),
        [
            0, 0, 0, 2, // bit size
            0, 0, 0, 2, // words
            0, 0, 0, 2, 0, 0, 0, 0, // marker: one literal word
            0, 0, 0, 0, 0, 0, 0, 2, // literal: bit 1
            0, 0, 0, 0, // marker index
        ]
    );
}

#[test]
fn round_trips_and_reports_length() {
    for s in scripts() {
        let mut bytes = serialized(&s.bitmap);
        assert_eq!(s.bitmap.serialize_to(&mut Vec::new()).unwrap(), bytes.len());
        let len = bytes.len();
        bytes.extend_from_slice(b"trailing");
        let (read, used) = EwahBitmap::read(&bytes).expect("valid");
        assert_eq!(used, len);
        assert_eq!(read.buffer(), s.bitmap.buffer());
        assert_eq!(read.rlw_position(), s.bitmap.rlw_position());
        assert_eq!(read.bit_size(), s.bitmap.bit_size() as u32 as usize);
    }
}

#[test]
fn rejects_truncated_and_malformed_input() {
    let mut b = EwahBitmap::new();
    b.add(5);
    b.add_empty_words(true, 3);
    b.add(9);
    let good = serialized(&b);
    (0..good.len()).for_each(|n| assert!(EwahBitmap::read(&good[..n]).is_none(), "prefix {n}"));

    let with = |words: &[u64], rlw: u32| {
        let mut out = vec![0, 0, 0, 64];
        out.extend((words.len() as u32).to_be_bytes());
        words.iter().for_each(|w| out.extend(w.to_be_bytes()));
        out.extend(rlw.to_be_bytes());
        EwahBitmap::read(&out).map(|(b, _)| b)
    };
    let mut one_literal = marker(false, 0);
    inkwell::ewah::ewah_rlw::set_literal_words(&mut one_literal, 1);
    assert!(with(&[one_literal, 7], 0).is_some());
    assert!(with(&[], 0).is_none());
    assert!(with(&[one_literal], 0).is_none());
    assert!(with(&[one_literal, 7, 0], 0).is_none());
    assert!(with(&[marker(true, 1), marker(false, 2)], 0).is_none());
    assert!(with(&[marker(true, 1), marker(false, 2)], 1).is_some());
    assert!(with(&[one_literal, 7], 1).is_none());
}

#[test]
fn matches_c() {
    let git = git_dir();
    let mut probe = Probe::new("ewah_io_probe");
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

    let all = scripts();
    let mut rng = Rng::new(0x10);
    for s in &all {
        let bytes = serialized(&s.bitmap);
        let args = s.c_args();
        probe
            .prelude(&s.c_array())
            .constant(&format!("ser({args}, 0)"), bytes.len() as i128)
            .constant(&format!("ser({args}, 1)"), bytes.len() as i128)
            .constant(&format!("ser({args}, 2)"), fnv_bytes(&bytes));

        let cut = rng.below(bytes.len());
        let extra = [bytes.clone(), b"junk".to_vec()].concat();
        for input in [bytes.clone(), extra, bytes[..cut].to_vec()] {
            let data = c_string(&input);
            let len = input.len();
            match EwahBitmap::read(&input) {
                Some((b, used)) => {
                    probe
                        .constant(&format!("rd({data}, {len}, 0)"), used as i128)
                        .constant(&format!("rd({data}, {len}, 1)"), b.bit_size() as i128)
                        .constant(&format!("rd({data}, {len}, 2)"), b.buffer().len() as i128)
                        .constant(&format!("rd({data}, {len}, 3)"), b.rlw_position() as i128)
                        .constant(
                            &format!("rd({data}, {len}, 4)"),
                            fnv(b.buffer().iter().copied()),
                        );
                }
                None => {
                    probe.constant(&format!("rd({data}, {len}, 0)"), -1);
                }
            }
        }
    }

    probe.run();
}
