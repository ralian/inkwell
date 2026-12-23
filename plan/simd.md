# SIMD opportunities

This note lists the places in `rust/inkwell` where SIMD could plausibly
help, and the components still to come that are worth a look when they are
ported. It is deliberately conservative: most of git's low-level code is
serial (rolling hashes, varints, table lookups), memory-bound, or already
covered by a crate that uses SIMD internally. Nothing here should be done
without a benchmark that shows the scalar code is the bottleneck. There is no
benchmark harness in `rust/` yet; adding one (`criterion` or `divan`) comes
first.

## How to add SIMD, in order of preference

1. **Use a crate that already does it.** `memchr`, `sha1`/`sha2` (SHA-NI and
   ARMv8 crypto with runtime detection), `zlib-rs`/`flate2`,
   `aho-corasick`, `regex`, `simdutf8`. No `unsafe` in `inkwell`.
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

### Not worth it

- `rabin` / `rabin_step` (`diff/delta.rs`): a rolling hash with a table
  lookup per byte; each step depends on the last.
- `span_hash` (`diff/core.rs`): serial, at most 64 bytes.
- `patch` (`diff/patch.rs`): the work is `extend_from_slice`, which is
  already `memcpy`.
- `varint`: one value at a time, usually 1–3 bytes.
- `hex_to_bytes`, `hex2chr`: inputs are 40–64 bytes.
- `ctype`: per-byte predicates; any SIMD belongs in the caller's scan.
- `EwahBitmap::xor`, `add`, `or_words`, `Bitmap::to_ewah`: branch on every
  word (empty, full, literal) to build the compressed form.
- `EwahBitmap::read` (`ewah_io.rs`): the big-endian word swap
  auto-vectorizes with SSSE3, and the cost is I/O.
- `checksum`: debug output only.
- `sha1`, `sha2`: the crates already use the CPU's SHA instructions.

## Future components

### Git level 0, not yet ported

| Component | Idea |
|---|---|
| `git-zlib` | Use `zlib-rs` (or `flate2` with the `zlib-rs` backend), which already has SIMD Adler-32, CRC-32 and inflate. No intrinsics of our own. |
| `kwset` | Replace with `aho-corasick`, which has a SIMD (Teddy) prefilter for small pattern sets. This replaces the algorithm rather than porting it, so `grep -F` match order and results must be checked against git. |
| `xdiff/xprepare`, `xdiff/xutils` | Split records with `memchr` for `\n`. `xdl_hash_record` is serial and stays scalar. |
| `sha1dc/sha1`, `sha1dc/ubc_check` | Not a candidate. Collision detection is serial per block; consider the `sha1-checked` crate instead of a port. |

`diff-delta`'s `longest_match` above is the only level 0 hot loop we have
found that SIMD clearly helps. `wildmatch`, `linear-assignment`, `parse`,
`xdiff/xhistogram`, `xdiff/xpatience` and the rest are branchy or work on
small inputs.

### Higher levels

| Component | Level | Idea |
|---|---|---|
| `convert` (`gather_convert_stats`), libgit2 `src/util/str` (`git_str_gather_text_stats`), libgit2 `src/libgit2/crlf` | 3–4 | Counting CR, LF, CRLF, NUL and control bytes over a whole blob, run on `add` and `checkout` when text/eol attributes apply. Counting with `memchr`-style chunked compares (or the `bytecount` crate) avoids one branch per byte. The CRLF conversion itself can find CRs with `memchr`. |
| `xdiff-interface` (`buffer_is_binary`), libgit2 `diff_file` binary check | 3 | Search the first 8000 bytes for NUL with `memchr`. |
| `utf8`, libgit2 `src/util/utf8` | 1, 0 | Validation is `std::str::from_utf8`, or `simdutf8` if it shows up in profiles. Width calculation stays scalar. |
| `hex` (`oid_to_hex`, `hash_to_hex`) | 3 | Called once per object in `rev-list`, `ls-tree` and `cat-file --batch` output. A SIMD hex encoder (or the `faster-hex` crate) could help those commands. Low priority: 20–32 bytes each. |
| `pack-bitmap`, `pack-bitmap-write`, `pseudo-merge` | 3–4 | Use the `Bitmap` operations above; the popcount and chunked-compare changes carry over with no extra work. |
| `grep`, `diffcore-pickaxe` | 3–4 | Use the `regex` / `memchr::memmem` crates, which are already SIMD. |

Everything else in the later levels (refs, reftable, config, the object
database, revision walking) is pointer chasing, parsing or I/O, where SIMD
does not help.
