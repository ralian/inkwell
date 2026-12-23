# Git `ewah` and the Rust standard library

Git's `ewah/` directory is a vendored copy of EWAH (Enhanced Word-Aligned
Hybrid), a compressed bitmap format. A buffer of 64-bit words is split into
groups: a marker word ("running length word") counts a run of all-0 or
all-1 words and how many literal words follow it. Git uses it for
reachability bitmaps (`.bitmap` files for packs and multi-pack indexes, in
`pack-bitmap.c`, `pack-bitmap-write.c`, `pseudo-merge.c`) and for the
split-index, untracked-cache and fsmonitor index extensions. libgit2 does
not use it.

Everything lives in `inkwell::ewah`.

## `ewah/ewah_bitmap.c` and `ewah/ewok_rlw.h` word helpers

`inkwell::ewah::EwahBitmap` builds exactly the same buffer as git for the
same calls: same words, same marker position, same bit size.
`rust/inkwell/tests/ewah_bitmap.rs` compares the buffer, the decompressed
words, the set positions, the checksum and every return value with git's C
code for 160 scripts of operations, plus runs too long to decompress.
`rust/inkwell/tests/ewah_rlw.rs` compares the marker-word helpers.

| Git | Rust |
|---|---|
| `struct ewah_bitmap` | `EwahBitmap`, which owns a `Vec<Eword>`; the marker is an index |
| `ewah_new` | `EwahBitmap::new` (and `Default`) |
| `ewah_free` | `Drop` |
| `ewah_clear` (static) | `EwahBitmap::clear` |
| `ewah_pool_new`, `ewah_pool_free` | not kept: a pool of 16 reusable bitmaps is the allocator's job; use `new` / `clear` |
| `ewah_add` | `EwahBitmap::add` |
| `ewah_add_empty_words` | `EwahBitmap::add_empty_words` |
| `ewah_add_dirty_words` | `EwahBitmap::add_dirty_words` |
| `ewah_set` | `EwahBitmap::set`, `None` for a bit below `bit_size` (git asserts) |
| `struct ewah_iterator`, `ewah_iterator_init`, `ewah_iterator_next` | `EwahBitmap::words`, an `Iterator<Item = Eword>` |
| `ewah_each_bit` | `EwahBitmap::ones`, an iterator of positions instead of a callback |
| `struct ewah_or_iterator` and its `init` / `next` / `release` | `ewah_bitmap::or_words`; release is `Drop` |
| `ewah_checksum` | `EwahBitmap::checksum` |
| `buffer`, `bit_size`, `rlw` fields | `buffer()`, `bit_size()`, `rlw_position()` |
| `rlw_get_run_bit`, `rlw_set_run_bit`, `rlw_xor_run_bit` | `ewah_rlw::run_bit`, `set_run_bit`, `xor_run_bit` |
| `rlw_get_running_len`, `rlw_set_running_len` | `ewah_rlw::running_len`, `set_running_len` |
| `rlw_get_literal_words`, `rlw_set_literal_words` | `ewah_rlw::literal_words`, `set_literal_words` |
| `rlw_size` | `ewah_rlw::size` |
| `RLW_*` constants | `ewah_rlw::RLW_*` |

### Standard library replacements

| Git | Rust |
|---|---|
| `ewah_bit_popcount64` | `u64::count_ones` |
| `ewah_bit_ctz64` | `u64::trailing_zeros` |
| `ALLOC_GROW` buffer | `Vec<Eword>` |
| `min_size`, `max_size` | `usize::min`, `usize::max` |
| `DIV_ROUND_UP` | `usize::div_ceil` |
| run-splitting `while` loop | `iter::repeat_n` of full markers, then the remainder |

### Kept from git on purpose

- **Setting a bit in a run of 1s.** If the last word was added as part of a
  run of 1s, `set` shortens the run by one word and adds a literal holding
  only the new bit, so the rest of that word's 1s are lost. Git does the
  same; the C comparison checks it.
- **`checksum` reads the buffer in the machine's byte order**, as git does,
  so its value differs between little- and big-endian machines. Git only
  prints it in debug output.

## `ewah/ewah_rlw.c` and `ewah_xor`

`inkwell::ewah::ewah_rlw::RlwIterator` walks a bitmap one group at a time
without decompressing it. Its only user in git is `ewah_xor`, which lives in
`ewah_bitmap.c` but is ported with it as `EwahBitmap::xor`.
`rust/inkwell/tests/ewah_rlw.rs` compares 600 XORs of random bitmaps with
git's, word for word, and discards then discharges random spans with both
iterators.

| Git | Rust |
|---|---|
| `struct rlw_iterator` | `RlwIterator<'a>`, borrowing the bitmap |
| `rlwit_init` | `RlwIterator::new` |
| `rlwit_word_size` | `RlwIterator::word_size` |
| `rlwit_literal_words` | not kept: it only locates the literals, which `RlwIterator::literals` returns as a slice |
| `rlwit_discard_first_words` | `RlwIterator::discard_first_words` |
| `rlwit_discharge` | `RlwIterator::discharge` |
| `it->rlw.running_len`, `running_bit`, `literal_words` | `running_len()`, `running_bit()`, `literals().len()` |
| `it->rlw.literal_word_offset` | dropped: always 0 in git |
| `ewah_xor(a, b, out)` | `a.xor(&b)`, returning a new bitmap; git's callers always pass a new or cleared one |

An iterator over an empty buffer starts with an empty group. Git leaves
its fields uninitialised in that case; it cannot happen for bitmaps git
builds.

## `ewah/bitmap.c`

`inkwell::ewah::Bitmap` is the plain, uncompressed bitmap. Bits can be set
and cleared in any order. `rust/inkwell/tests/ewah_plain_bitmap.rs`
compares every function with git's C code on random bitmaps, and on plain
bitmaps built to equal, contain and be contained by EWAH bitmaps, so the
equality and subset checks see both answers.

| Git | Rust |
|---|---|
| `struct bitmap` | `Bitmap`, which owns a `Vec<Eword>` |
| `bitmap_new` | `Bitmap::new` (and `Default`) |
| `bitmap_word_alloc` | `Bitmap::with_capacity` |
| `bitmap_dup` | `Clone` |
| `bitmap_free` | `Drop` |
| `bitmap_set`, `bitmap_unset`, `bitmap_get` | `Bitmap::set`, `unset`, `get` |
| `bitmap_equals` | `PartialEq for Bitmap` |
| `bitmap_equals_ewah` | `PartialEq<EwahBitmap> for Bitmap` |
| `bitmap_is_subset(a, b)` | `!a.is_subset(&b)`: see below |
| `ewah_bitmap_is_subset` | `EwahBitmap::is_subset_of` |
| `bitmap_to_ewah` | `Bitmap::to_ewah` |
| `ewah_to_bitmap` | `EwahBitmap::to_bitmap` |
| `bitmap_and_not`, `bitmap_or` | `Bitmap::and_not`, `or` |
| `bitmap_or_ewah` | `Bitmap::or_ewah` |
| `bitmap_popcount` | `Bitmap::count_ones` |
| `ewah_bitmap_popcount` | `EwahBitmap::count_ones` |
| `bitmap_is_empty` | `Bitmap::is_empty` |
| `words`, `word_alloc` fields | `words()`, `words().len()` |

> [!WARNING]
> **`bitmap_is_subset` returns the opposite of its name.** It returns 1 when
> the first bitmap has a bit the second lacks, although its header comment
> says it returns 1 for a subset. Git's caller relies on the real behaviour
> (`c_not_p = bitmap_is_subset(c, p)` in `pack-bitmap-write.c`).
> `Bitmap::is_subset` means what it says, so a port of such a call is
> `!c.is_subset(&p)`. `ewah_bitmap_is_subset` is not inverted.

### Differences that cannot be observed

- **Word count.** Git allocates 32 words up front and grows by half again
  (`ALLOC_GROW`); `Bitmap` stores only up to the highest word touched. The
  extra words are always zero, and every comparison, count and conversion
  treats missing words as zero, so only `words().len()` differs.
- **`or_ewah` trusts the words, not the bit size.** Git sizes its array from
  the EWAH bitmap's bit size and would write past it if the bit size were
  too small; `or_ewah` grows to fit every word.

### Kept from git

- `to_ewah` of an empty bitmap is one empty word, with a bit size of 64.
- `to_ewah` stops at the last non-zero word, so trailing zero words do not
  count towards the bit size.

## `ewah/ewah_io.c`

The on-disk form, shared with JGit: a 4-byte bit size, a 4-byte word count
N, N 8-byte words, and the 4-byte index of the last marker word, all
big-endian. `rust/inkwell/tests/ewah_io.rs` checks that Rust writes exactly
git's bytes for 84 bitmaps, and that git's reader gives the same bitmap,
byte count or error as `EwahBitmap::read` for complete, padded and
truncated input.

| Git | Rust |
|---|---|
| `ewah_serialize_to(self, write_fun, data)` | `EwahBitmap::serialize_to(&mut impl io::Write)`, `io::Result<usize>` |
| `ewah_serialize_strbuf` | `EwahBitmap::serialize_into(&mut Vec<u8>)` |
| `ewah_read_mmap(self, map, len)` | `EwahBitmap::read(&[u8])`, returning `Option<(EwahBitmap, usize)>` |
| `htonl`, `htonll`, `get_be32`, `ntohll` | `to_be_bytes`, `from_be_bytes` |
| 2048-word staging buffer | not needed: each word is written as it is converted |

Kept from git: the bit size, word count and marker index are written as
32-bit values, so larger values keep only their low 32 bits.

> [!NOTE]
> **`read` rejects input that git accepts.** Git's reader trusts the words
> and the marker index, and a bad one makes later operations read or write
> out of bounds. `read` returns `None` unless there is at least one word,
> the literal counts end exactly at the last word, and the marker index is
> the last marker word. Git always writes bitmaps like that; the tests
> check that every bitmap git writes is accepted.

### Not tested

A single marker holds up to 2³¹ − 1 literal words. Reaching that limit
takes 16 GiB, so the overflow into a new marker in `add`, `add_dirty_words`
and `set` is not compared with git. Runs past the 2³² − 1 limit are.
