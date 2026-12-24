# SIMD opportunities

This note lists the places in `rust/inkwell` where SIMD could plausibly
help, and the components still to come that are worth a look when they are
ported. It is deliberately conservative: most of git's low-level code is
serial (rolling hashes, varints, table lookups), memory-bound, or already
covered by a crate that uses SIMD internally. Nothing here should be done
without a benchmark that shows the scalar code is the bottleneck. There is no
benchmark harness in `rust/` yet; adding one (`criterion` or `divan`) comes
first.

## Dependencies in use

`rust/inkwell` currently depends on:

| Crate | Version | Used for | SIMD |
|---|---|---|---|
| `sha1` | 0.11 | plain SHA-1 (`block-sha1/sha1`); see `plan/block-sha1.md` | SHA-NI on x86/x86_64 and the AArch64 SHA-2 extension, selected at runtime with `cpufeatures`; otherwise the portable software backend |
| `sha2` | 0.11 | SHA-256 (`sha256/block/sha256`, libgit2 builtin SHA-256); see `plan/sha256.md` | SHA-NI on x86/x86_64 and the AArch64 SHA-2 extension, selected at runtime with `cpufeatures`; otherwise the portable software backend |
| `zlib-rs` | 0.6 | `git-zlib`; see `plan/git-zlib.md` | Adler-32 (AVX2 / NEON / wasm simd128), CRC-32 (`pclmulqdq` / AArch64 CRC), selected at runtime |
| `regex` | 1.13 | git and libgit2 regular expressions; see `plan/regexp.md` | Literal prefilters (`memchr`, Teddy / Aho-Corasick) and SIMD-capable automata inside the crate |

`regex` is declared but no code uses it yet; the callers in `plan/regexp.md`
are not ported. `memmap2` and `libc` are also dependencies, without SIMD.

`inkwell` itself has no `std::arch` code. Its `unsafe` is limited to memory
maps (`map`, and `odb/pack.rs`, which maps packs) and a few system calls
(`tempfile`, `lockfile`). The crates above keep their own SIMD behind runtime
detection.

Suggested later, not dependencies yet: `aho-corasick` as a direct
dependency (`regex` already pulls it in), `simdutf8`, `icu_properties`.
`memchr` is already in the lockfile through `regex`. UTF-8 iteration is a
standard-library job, not an ICU job; see `plan/utf8.md`.

## How to add SIMD, in order of preference

1. **Use a crate that already does it.** Already in use: `sha1`, `sha2`,
   `zlib-rs`, `regex`. Still candidates: `aho-corasick`, `simdutf8`.
   No new `unsafe` in `inkwell`.
2. **Write code that LLVM auto-vectorizes**: fixed-size chunks
   (`as_chunks`, `chunks_exact`), no early exit inside the chunk, then a
   scalar tail. Check the result in the assembly (`cargo asm` or Compiler
   Explorer).
3. **Enable target features**: the default `x86_64` target is SSE2 only,
   with no `POPCNT`, `SSSE3` or `AVX2`. Either build with
   `-C target-cpu=x86-64-v2`/`v3`, or compile a hot function twice with
   `#[target_feature(enable = "...")]` and pick at runtime with
   `is_x86_feature_detected!`.
4. **`std::arch` intrinsics**, only as a last resort, behind runtime
   detection, with a scalar fallback that the tests compare against.
   `std::simd` (portable SIMD) is nightly-only; the workspace is on stable,
   so do not use it.

Any SIMD path must give exactly the same output as the scalar path, which in
turn matches git. The existing C comparison tests cover this as long as they
run on a machine that takes the SIMD path; add a test that forces the scalar
path too.

## Already ported

### Worth doing

| Function | Where | Idea | Why it might pay |
|---|---|---|---|
| `DeltaIndex::longest_match` | `src/diff/delta.rs` | Compare source and target 8 or 16 bytes at a time (XOR of `u64`/`u128` words, `trailing_zeros` to find the first difference) instead of `zip().take_while()` byte by byte. Plain integer chunks first; SSE2/NEON `cmpeq` + `movemask` only if that is not enough. | This is the inner loop of delta creation, which dominates `git repack` / `pack-objects` CPU time. A match is compared up to the end of either buffer (not capped at `GOOD_ENOUGH`), so long matches are common on similar blobs. The output is unchanged: only the length of the common prefix is computed. |
| `Bitmap::count_ones`, `EwahBitmap::count_ones` | `src/ewah/bitmap.rs` | No code change: enable `popcnt` (x86-64-v2), or `avx2`/`avx512vpopcntdq` via multiversioning. | Without `POPCNT`, `u64::count_ones` compiles to a bit-twiddling sequence. Pack bitmaps count bits over whole bitmaps (`bitmap_popcount` in `pack-bitmap.c`, `rev-list --count --use-bitmap-index`). |

### Maybe, after profiling

| Function | Where | Idea | Caveat |
|---|---|---|---|
| `Bitmap::is_empty`, `is_subset`, `PartialEq`, `PartialEq<EwahBitmap>` | `src/ewah/bitmap.rs` | `.all()` exits early, which stops vectorization. Fold over `as_chunks::<4>()` (OR or AND-NOT of each chunk, test once per chunk), then a scalar tail. | Bitmaps are usually a few thousand words; the early exit may be worth more than the vector width. `and_not` and `or` already auto-vectorize. |
| `SpanCounts::new` | `src/diff/core.rs` | Find newlines with `memchr` instead of `split_inclusive`. | The hash per span is serial and the `HashMap` dominates. A bigger win is not allocating a `Cow::Owned` line for every CRLF line; do that before any SIMD. |
| `TextStats::gather` (git's `gather_stats`), the CRLF conversion | `src/convert.rs` | Count CR, LF, CRLF, NUL and control bytes with chunked compares (or the `bytecount` crate) instead of one branch per byte. Find CRs with `memchr`. | Runs over a whole file when it is staged and text or eol attributes, or `core.autocrlf`, apply. The same bytes are also hashed and deflated, which probably costs more. |
| `xdiff::prepare`, `xdiff::utils` (`hash_record`) | `src/xdiff/prepare.rs`, `src/xdiff/utils.rs` | Split records with `memchr` for `\n`. `hash_record` is serial and stays scalar. | The current ports walk one byte at a time looking for `\n`. Worth it only if prepare shows up in profiles. |

### Not worth it

- `rabin` / `rabin_step` (`diff/delta.rs`): a rolling hash with a table
  lookup per byte; each step depends on the last.
- `span_hash` (`diff/core.rs`): serial, at most 64 bytes.
- `patch` (`diff/patch.rs`): the work is `extend_from_slice`, which is
  already `memcpy`.
- `odb`: reading an object is `zlib-rs` and `patch`, and writing one is
  `zlib-rs` and the hash crates. For long delta chains a cache of delta
  bases would help more than SIMD (`plan/odb.md`).
- `read_cache`: parsing and comparing short names, and system calls.
- `varint`: one value at a time, usually 1–3 bytes.
- `hex_to_bytes`, `hex2chr`: inputs are 40–64 bytes.
- `ctype`: per-byte predicates; any SIMD belongs in the caller's scan.
- `EwahBitmap::xor`, `add`, `or_words`, `Bitmap::to_ewah`: branch on every
  word (empty, full, literal) to build the compressed form.
- `EwahBitmap::read` (`ewah_io.rs`): the big-endian word swap
  auto-vectorizes with SSSE3, and the cost is I/O.
- `checksum`: debug output only.
- `sha1`, `sha2`: the crates already use the CPU's SHA instructions.
- `zlib`: `zlib-rs` already uses SIMD Adler-32 and CRC-32. No intrinsics of
  our own.

## Future components

### Git level 0, not yet ported

| Component | Idea |
|---|---|
| `kwset` | Replace with `aho-corasick`, which has a SIMD (Teddy) prefilter for small pattern sets. This replaces the algorithm rather than porting it, so `grep -F` match order and results must be checked against git. |
| `sha1dc/sha1`, `sha1dc/ubc_check` | Not a candidate. Collision detection is serial per block; consider the `sha1-checked` crate instead of a port. |
| `sigchain`, `thread-utils` | Not SIMD candidates. Signals and CPU counts. The same goes for `mem-pool` and `trace2/tr2_tbuf`, of which only the types are ported. |

`diff-delta`'s `longest_match` above is the only level 0 hot loop we have
found that SIMD clearly helps. `wildmatch`, `linear-assignment`, `parse`,
`xdiff/xhistogram`, `xdiff/xpatience` and the rest are branchy or work on
small inputs.

### Higher levels

| Component | Level | Idea |
|---|---|---|
| libgit2 `src/util/str` (`git_str_gather_text_stats`), libgit2 `src/libgit2/crlf` | 3–4 | The same as `TextStats::gather` above. |
| `xdiff-interface` (`buffer_is_binary`), libgit2 `diff_file` binary check | 3 | Search the first 8000 bytes for NUL with `memchr`. |
| `utf8`, libgit2 `src/util/utf8` | 1, 0 | Do not reimplement UTF-8 iteration and do not take ICU for it. Decode with `std::str::from_utf8` / `char` decoding, then apply git's and libgit2's extra noncharacter checks (`plan/utf8.md`). Validation of a whole buffer can use `from_utf8`, or `simdutf8` if it shows up in profiles. Display width stays scalar. Git's `unicode-width.h` tables can be replaced by `icu_properties` (`EastAsianWidth`, `GeneralCategory`) only after a check against `git_wcwidth`; that is property lookup, not iteration. |
| `hex` (`oid_to_hex`, `hash_to_hex`) | 3 | Called once per object in `rev-list`, `ls-tree` and `cat-file --batch` output. A SIMD hex encoder (or the `faster-hex` crate) could help those commands. Low priority: 20–32 bytes each. |
| `pack-bitmap`, `pack-bitmap-write`, `pseudo-merge` | 3–4 | Use the `Bitmap` operations above; the popcount and chunked-compare changes carry over with no extra work. |
| `grep`, `diffcore-pickaxe` | 3–4 | Use the `regex` crate (`plan/regexp.md`). Literal `-S` pickaxe can use `memchr::memmem`. Both are already SIMD. |

Everything else in the later levels (refs, reftable, config, revision
walking) is pointer chasing, parsing or I/O, where SIMD
does not help.
