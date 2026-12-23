//! Shared helpers for the EWAH tests: scripts of bitmap operations that run
//! both on [`EwahBitmap`] and, through a probe, on git's C code.

use inkwell::ewah::{EwahBitmap, Eword};

use super::Rng;

/// Stubs for the git helpers the EWAH C files call, and `fnv_word`, which
/// mixes a word into an FNV-1a hash byte by byte, lowest byte first.
pub const C_STUBS: &str = "#undef error
NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

int error(const char *err UNUSED, ...)
{
	return -1;
}

void *xmalloc(size_t size)
{
	void *p = malloc(size ? size : 1);
	if (!p)
		abort();
	return p;
}

void *xcalloc(size_t nmemb, size_t size)
{
	void *p = calloc(nmemb ? nmemb : 1, size ? size : 1);
	if (!p)
		abort();
	return p;
}

void *xrealloc(void *ptr, size_t size)
{
	void *p = realloc(ptr, size ? size : 1);
	if (!p)
		abort();
	return p;
}

struct strbuf;
void strbuf_add(struct strbuf *sb UNUSED, const void *data UNUSED, size_t len UNUSED)
{
	abort();
}

#define FNV_INIT 14695981039346656037ULL

static void fnv_word(unsigned long long *h, unsigned long long w)
{
	int k;
	for (k = 0; k < 8; k++)
		*h = (*h ^ ((w >> (8 * k)) & 0xff)) * 1099511628211ULL;
}

static long long fnv_result(unsigned long long h)
{
	return (long long)(h >> 1);
}";

/// `build(ops, n, &added)` runs a script (see [`Op::encode`]) on a new C
/// bitmap and returns it, adding the return values of `ewah_add` and
/// `ewah_add_empty_words` to `added`.
pub const C_BUILD: &str =
    "static struct ewah_bitmap *build(const unsigned long long *ops, size_t n,
		unsigned long long *added)
{
	struct ewah_bitmap *b = ewah_new();
	size_t i = 0;

	while (i < n) {
		switch (ops[i]) {
		case 1:
			ewah_set(b, ops[i + 1]);
			i += 2;
			break;
		case 2:
			*added += ewah_add(b, ops[i + 1]);
			i += 2;
			break;
		case 3:
			*added += ewah_add_empty_words(b, (int)ops[i + 1], ops[i + 2]);
			i += 3;
			break;
		case 4:
			ewah_add_dirty_words(b, (const eword_t *)&ops[i + 3], ops[i + 2],
					     (int)ops[i + 1]);
			i += 3 + ops[i + 2];
			break;
		default:
			abort();
		}
	}
	return b;
}";

/// The FNV-1a hash of `words`, mixed as `fnv_word` does in C and shifted to
/// fit a `long long`.
pub fn fnv(words: impl IntoIterator<Item = u64>) -> i128 {
    let h = words.into_iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, w| {
        w.to_le_bytes()
            .iter()
            .fold(h, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    });
    i128::from(h >> 1)
}

/// One operation on an [`EwahBitmap`].
#[derive(Clone, Debug)]
pub enum Op {
    /// `ewah_set`.
    Set(usize),
    /// `ewah_add`.
    Add(Eword),
    /// `ewah_add_empty_words`.
    Empty(bool, usize),
    /// `ewah_add_dirty_words`, with `negate` first.
    Dirty(bool, Vec<Eword>),
}

impl Op {
    /// Apply to a Rust bitmap; returns the value `build` adds to `added`.
    pub fn apply(&self, b: &mut EwahBitmap) -> usize {
        match self {
            Op::Set(i) => {
                b.set(*i).expect("positions increase");
                0
            }
            Op::Add(w) => b.add(*w),
            Op::Empty(v, n) => b.add_empty_words(*v, *n),
            Op::Dirty(negate, words) => {
                b.add_dirty_words(words, *negate);
                0
            }
        }
    }

    /// The words `build` reads for this operation.
    pub fn encode(&self) -> Vec<u64> {
        match self {
            Op::Set(i) => vec![1, *i as u64],
            Op::Add(w) => vec![2, *w],
            Op::Empty(v, n) => vec![3, u64::from(*v), *n as u64],
            Op::Dirty(negate, words) => [
                vec![4, u64::from(*negate), words.len() as u64],
                words.clone(),
            ]
            .concat(),
        }
    }
}

/// A named script and the Rust bitmap it builds.
pub struct Script {
    pub name: String,
    pub ops: Vec<Op>,
    pub bitmap: EwahBitmap,
    pub added: usize,
}

impl Script {
    /// Run `ops` on a new Rust bitmap.
    pub fn new(name: impl Into<String>, ops: Vec<Op>) -> Self {
        let mut bitmap = EwahBitmap::new();
        let added = ops.iter().map(|op| op.apply(&mut bitmap)).sum();
        Script {
            name: name.into(),
            ops,
            bitmap,
            added,
        }
    }

    /// `static const unsigned long long <name>[] = {...};` for the probe.
    pub fn c_array(&self) -> String {
        let words: Vec<String> = self
            .ops
            .iter()
            .flat_map(Op::encode)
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

    /// The C arguments `ops, n` for this script.
    pub fn c_args(&self) -> String {
        format!(
            "{}, {}",
            self.name,
            self.ops.iter().map(|op| op.encode().len()).sum::<usize>()
        )
    }
}

/// A random word: often 0, all 1s, or a single bit, so runs form.
pub fn word(rng: &mut Rng) -> Eword {
    match rng.below(6) {
        0 | 1 => 0,
        2 => Eword::MAX,
        3 => 1 << rng.below(64),
        4 => !(1 << rng.below(64)),
        _ => rng.below(usize::MAX) as Eword,
    }
}

/// A random script of up to `len` steps whose runs stay short enough to
/// decompress. Set positions are generated after the bits so far, so they
/// always increase. One step in ten sets a dense run of bits, which fills
/// whole words with 1s.
pub fn random_ops(rng: &mut Rng, len: usize) -> Vec<Op> {
    let mut b = EwahBitmap::new();
    (0..1 + rng.below(len))
        .flat_map(|_| {
            let step = match rng.below(10) {
                0..=3 => {
                    let gap = match rng.below(5) {
                        0 => 0,
                        1 => rng.below(4),
                        2 => rng.below(64),
                        3 => rng.below(200),
                        _ => rng.below(5000),
                    };
                    vec![Op::Set(b.bit_size() + gap)]
                }
                4..=5 => vec![Op::Add(word(rng))],
                6..=7 => vec![Op::Empty(rng.below(2) == 1, rng.below(40))],
                8 => {
                    let n = rng.below(6);
                    vec![Op::Dirty(
                        rng.below(2) == 1,
                        (0..n).map(|_| word(rng)).collect(),
                    )]
                }
                _ => {
                    let start = b.bit_size() + rng.below(64);
                    (start..start + 1 + rng.below(140)).map(Op::Set).collect()
                }
            };
            step.iter().for_each(|op| {
                op.apply(&mut b);
            });
            step
        })
        .collect()
}
