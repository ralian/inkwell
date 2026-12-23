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

### Not tested

A single marker holds up to 2³¹ − 1 literal words. Reaching that limit
takes 16 GiB, so the overflow into a new marker in `add`, `add_dirty_words`
and `set` is not compared with git. Runs past the 2³² − 1 limit are.
