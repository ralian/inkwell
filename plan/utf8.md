# Git `utf8`, libgit2 `src/util/utf8`, and Unicode crates

Git's `utf8.c` / `utf8.h` and libgit2's `src/util/utf8` decode UTF-8 one
code point at a time. Git then looks up a display width from the generated
`unicode-width.h` tables. libgit2's unit only iterates, counts, and finds
the valid prefix. Neither component is ported yet, except for `is_hfs_dotgit`
and its `pick_one_utf8_char`, private to `inkwell::verify_path`, which decodes
with `std::str::from_utf8` and rejects U+FFFE and U+FFFF as described below.

`ensure_utf8` for commit messages is in `inkwell::commit` (`plan/commit.md`). It
is from `commit.c` and has rules of its own: it also rejects U+FDD0–U+FDEF and
every code point that ends in `FFFE` or `FFFF`. `reencode_string`, which
`working-tree-encoding` needs, is not ported (`plan/convert.md`).

Do not reimplement the UTF-8 state machines, and do not take ICU for
iteration. ICU4X (`icu` 2.4 / `icu_properties`) is a Unicode-property
library. Its UTF-8 iterators exist to pair a decoded `char` with a
`CodePointTrie` lookup. Decoding itself is already in the Rust standard
library.

## Iteration

| Need | Use |
|---|---|
| Validate a whole buffer | `std::str::from_utf8`, or `simdutf8` if a profile asks for it |
| Walk valid UTF-8 | `str::chars` / `char` decoding |
| Walk possibly invalid bytes | decode one sequence at a time from `&[u8]`; on error, git and libgit2 already define the recovery (see below) |
| UTF-8 ↔ UTF-16 (libgit2 `src/util/win32/utf-conv`) | `str::encode_utf16` and `String::from_utf16`, after checking Windows ill-formed input against libgit2 |

ICU is the wrong dependency for those rows. Pulling the `icu` meta-crate
would also bring calendars, collation, and locale data that git never uses.

Git's `pick_one_utf8_char` and libgit2's `git_utf8_iterate` are not quite
Unicode scalar-value decoding. After a standard decode they still reject
some noncharacters:

- Git rejects U+FFFE and U+FFFF. Other noncharacters, including U+FDD0–U+FDEF, stay valid.
- libgit2 `git_utf8_iterate` rejects U+FDD0–U+FDEF and every code point whose low 16 bits are `FFFE` or `FFFF` (U+FFFE, U+1FFFE, …).

`char` accepts those noncharacters, so the Rust wrappers keep the extra
checks. That is a few comparisons, not a second UTF-8 decoder.

libgit2's `git_utf8_char_length` and `git_utf8_valid_buf_length` are looser
than `git_utf8_iterate`. They only check the lead-byte class and that the
following bytes are continuations. Overlong sequences such as `C0 80` count
as one character, and a truncated sequence counts as one byte per leftover
byte. `libgit2/tests/util/utf8.c` checks that. A standard decoder would
change those counts, so the length helpers keep libgit2's class table (or
an equivalent lead-byte length) rather than `from_utf8`.

Git recovery is different again: `utf8_width` returns 0 and sets the
pointer to `NULL` on invalid input; `mbs_chrlen` then treats the bad
sequence as one raw byte; `utf8_strnwidth` falls back to the byte length.

## Display width

Git's `git_wcwidth` is Markus Kuhn's wcwidth, with git's generated
`unicode-width.h` intervals:

- U+0000 has width 0; other C0/C1 controls and DEL return −1.
- Combining / format ranges in the zero-width table have width 0.
- Soft hyphen U+00AD has width 1 (it is absent from git's zero-width table).
- East Asian Wide and Fullwidth have width 2.
- Everything else has width 1.

That lookup is per code point. It is not grapheme-cluster width, and it
does not apply Unicode's emoji ZWJ or ligature rules.

`icu_properties` can replace the generated tables: `EastAsianWidth` for
Wide/Fullwidth, `GeneralCategory` for Mn/Me/Cf, plus git's special cases
(controls, U+00AD, Hangul Jamo U+1160–U+11FF). Use `icu_properties`, not
the `icu` meta-crate. Check every code point git's table covers, and a
sample of unassigned ones, against `git_wcwidth` before dropping
`unicode-width.h`. Git's table is a snapshot; ICU follows current Unicode,
so a mismatch is a reason to keep git's intervals, not to silently follow
ICU.

The `unicode-width` crate is also not a drop-in. Current `unicode-width`
implements newer UAX #11 string rules (emoji sequences, grapheme extend,
default-ignorable). Git sums per-code-point wcwidth. Soft hyphen is another
known split: git returns 1.

Until that comparison exists, the conversion plan is:

1. Iterate with the standard library, plus the noncharacter checks above.
2. Keep git's width rules.
3. Consider `icu_properties` only as a replacement for `unicode-width.h`,
   after the check against `git_wcwidth`.

## SIMD

Width calculation stays scalar. Whole-buffer validation can use
`from_utf8` or `simdutf8`. See `plan/simd.md`.
