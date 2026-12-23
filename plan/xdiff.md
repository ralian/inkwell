# Git `xdiff`

Git's `xdiff/` is LibXDiff by Davide Libenzi, changed by git. It finds the
lines two files have in common, turns the rest into an edit script, writes
unified diff hunks, and merges three files. `inkwell::xdiff` ports it file
by file, one submodule per C file:

| C file | Rust module | Contents |
|---|---|---|
| `xdiff.h` | `xdiff` | flags |
| `xutils.c`, `xutils.h` | `xdiff::utils` | line hashing and comparison, hunk headers |
| `xtypes.h` | `xdiff` | `Record`, `File`, `Env` |
| `xprepare.c`, `xprepare.h` | `xdiff::prepare` | splitting and classifying lines, trimming |
| `xdiffi.c`, `xdiffi.h` | `xdiff::diffi` | Myers' diff, sliding changes, the edit script |
| `xpatience.c` | `xdiff::patience` | patience diff |
| `xhistogram.c` | `xdiff::histogram` | histogram diff |
| `xemit.c`, `xemit.h` | `xdiff::emit` | unified diff hunks |
| `xmerge.c` | `xdiff::merge` | three-way merge |

Each port is checked against git's own `xdiff/`, compiled with `ctype.c`
into a C program by `rust/inkwell/tests/common/xdiff.rs`. A test sends one
case per line, with byte strings in hex so that they can hold newlines,
and compares git's answer with the Rust one.

## Replaced by the standard library

| Git | Rust |
|---|---|
| `mmfile_t`, `xdl_mmfile_first`, `xdl_mmfile_size` | `&[u8]` |
| `chastore_t`, `xdl_cha_init`, `xdl_cha_alloc`, `xdl_cha_free` | `Vec` |
| `XDL_ALLOC_ARRAY`, `XDL_CALLOC_ARRAY`, `XDL_ALLOC_GROW`, `xdl_alloc_grow_helper` | `Vec` |
| `xdl_malloc`, `xdl_free`, ... | Rust allocation |
| `XDL_MIN`, `XDL_MAX`, `XDL_ABS` | `min`, `max`, `abs` |
| `XDL_ISSPACE` | `inkwell::ctype::is_space` (git's `isspace`: no `\v` or `\f`) |

Git's xdiff returns -1 when an allocation fails. Rust aborts on allocation
failure instead, so the ports do not return errors for it.

## Flags (`xdiff.h`)

The `xpparam_t.flags` bits keep their values and lose the `XDF_` prefix:
`NEED_MINIMAL`, `IGNORE_WHITESPACE`, `IGNORE_WHITESPACE_CHANGE`,
`IGNORE_WHITESPACE_AT_EOL`, `IGNORE_CR_AT_EOL`, `WHITESPACE_FLAGS`,
`IGNORE_BLANK_LINES`, `PATIENCE_DIFF`, `HISTOGRAM_DIFF`,
`DIFF_ALGORITHM_MASK` and `INDENT_HEURISTIC`. `XDF_DIFF_ALG` is
`xdiff::diff_alg`. Flags are `u64` (`unsigned long`).

## `xutils`

`rust/inkwell/tests/xdiff_utils.rs` compares 96 156 cases: line hashes
and `recmatch` / `blankline` for random lines under all 16 combinations of
the whitespace flags, `hashbits` and `bogosqrt` around powers of two,
`guess_lines`, `num_out`, and the hunk header and diff line callbacks.

| Git | Rust |
|---|---|
| `xdemitcb_t` | `utils::Emit` trait |
| `out_line(priv, mb, nbuf)` | `Emit::line(&mut self, parts)` |
| `out_hunk(priv, ...)`; `NULL` to get formatted header lines | `Emit::hunk`, whose default formats the header and calls `line` |
| callback returns -1 | callback returns `Err(Emit::Error)`, which is passed back |
| `xdl_bogosqrt` | `utils::bogosqrt` |
| `xdl_emit_diffrec` | `utils::emit_diffrec` |
| `xdl_guess_lines` | `utils::guess_lines` |
| `xdl_blankline` | `utils::blankline` |
| `xdl_recmatch` | `utils::recmatch` |
| `xdl_hash_record_verbatim` | `utils::hash_record_verbatim` |
| `xdl_hash_record_with_whitespace` | `utils::hash_record_with_whitespace` |
| `xdl_hash_record` | `utils::hash_record` |
| `xdl_hashbits` | `utils::hashbits` |
| `xdl_num_out` | `utils::push_num` |
| `xdl_emit_hunk_hdr`, `xdl_format_hunk_hdr` | `utils::emit_hunk_hdr`, `Emit::hunk` |
| `"\n\\ No newline at end of file\n"` | `utils::NO_NEWLINE` |

The hash functions take the rest of the file and return the hash and the
length of the line, newline included, instead of advancing a pointer.
`xdl_hash_record_verbatim` hashes two bytes per step; the Rust version is
the one-byte djb2 loop it is equal to.

Kept from git:

- **`push_num` writes a negative number's sign after its digits**
  (`12-`), because `xdl_num_out` writes the sign first into a buffer it
  fills backwards. Hunk headers never hold a negative number.
- The default hunk header is cut to git's 128-byte buffer, so a long
  function name is shortened.

`xdl_fall_back_diff` is in `xutils.c` but calls `xdl_do_diff`, so it is
ported in `xdiff::diffi`.

## `xprepare`

`rust/inkwell/tests/xdiff_prepare.rs` prepares 3 004 file pairs with
`xdl_prepare_env` and `prepare_env`, under the default, minimal,
patience, histogram and whitespace flags, and compares every line's class
and length, `dstart`, `dend`, `changed` and `reference_index`. The pairs
come from `common::xdiff::file_pair`: lines from a small pool, so that
lines repeat and differ only in whitespace, with blocks of new lines mixed
in. The test fails unless more than 100 lines are discarded for having
many matches among discarded lines (`xdl_clean_mmatch`), so that path
stays covered.

| Git | Rust |
|---|---|
| `xrecord_t` | `xdiff::Record` (`line`, `offset`, `class`) |
| `minimal_perfect_hash` | `Record::class` |
| `xdfile_t` | `xdiff::File` |
| `recs`, `nrec` | `File::recs`, `File::nrec()` |
| `changed[i]`, `changed[-1]`, `changed[nrec]` | `File::changed(i)`, `File::set_changed`, `File::changed_lines` |
| `reference_index`, `nreff` | `File::reference_index` (a `Vec`) |
| `xdfenv_t` | `xdiff::Env` (`file1`, `file2`) |
| `xdl_prepare_env` | `prepare::prepare_env` |
| `xdl_free_env` | `Drop` |
| `xdlclassifier_t`, `xdl_classify_record` | private `Classifier` |
| `xdl_prepare_ctx`, `xdl_trim_ends`, `xdl_cleanup_records`, `xdl_clean_mmatch` | private functions of the same names |

Kept from git:

- Classes are numbered in the order lines are first seen, the old file
  first. A line joins the newest class with the same hash whose first
  line it `recmatch`es, as git searches its hash chain newest first.
- The line-count guess (`xdl_guess_lines` on 20 lines for histogram, 256
  otherwise) still sizes the first allocations.
- Patience and histogram diffs skip trimming and discarding:
  `reference_index` stays empty and `dstart`, `dend` cover the whole file.

Where Rust differs from git:

- The classifier keeps a `HashMap` from line hash to its classes instead
  of git's `XDL_HASHLONG`-bucketed chains. Only lines with equal hashes
  are compared in either one, in the same order, so the classes are the
  same.
- `changed` is one `Vec<bool>` with the unchanged entries before the first
  line and after the last; `File::changed(i)` takes git's index, -1 to
  `nrec`.
- `prepare_env` cannot fail; git returns -1 when an allocation fails.

## `xdiffi`

`rust/inkwell/tests/xdiff_diffi.rs` includes `xdiffi.c` into its C program,
which reaches its static functions. For 4 031 file pairs it compares:

- the changed lines after `xdl_do_diff`;
- the changed lines after `xdl_change_compact` on both files, with and
  without `INDENT_HEURISTIC` and the histogram re-diff;
- the edit script from `xdl_build_script`, with the marks from
  `xdl_mark_ignorable_lines` and `xdl_mark_ignorable_regex`.

The regex is `^[ \t]*[b{]` for POSIX `regexec` and a closure doing the
same in Rust. Most pairs come from `file_pair`. 24 long pairs from a
2-line pool make the diff hit `xdl_split`'s cost limit, and three pairs of
34 000 lines each reach its snake heuristics: those run only once the cost
passes 256, which the limit `max(bogosqrt(ndiags), 256)` allows only from
65 536 lines in all. The test finished with every path of `xdl_split` and
of `xdl_change_compact` taken, counted once with temporary prints.

| Git | Rust |
|---|---|
| `xpparam_t` | `xdiff::Params` (`flags`, `ignore_regex`, `anchors`) |
| `regex_t **ignore_regex` | `&[LineFilter]`, `&dyn Fn(&[u8]) -> bool` on the whole line |
| `xdchange_t` list | `Vec<xdiff::Change>`, first to last |
| `xdl_free_script` | `Drop` |
| `xdl_do_diff` | `diffi::do_diff`, returning `Result<Env, Error>` |
| `xdl_recs_cmp`, `xdl_split`, `xdalgoenv_t`, `kvdf`, `kvdb` | private `Myers` |
| `xdl_change_compact` | `diffi::change_compact` |
| `struct xdlgroup`, `group_*` | private `Group` and its methods |
| `measure_split`, `score_add_split`, `score_cmp`, `get_indent` | private functions of the same names |
| `xdl_build_script` | `diffi::build_script` |
| `xdl_mark_ignorable_lines` | `diffi::mark_ignorable_lines` |
| `xdl_mark_ignorable_regex` | `diffi::mark_ignorable_regex` |
| `xdl_fall_back_diff` (`xutils.c`) | `diffi::fall_back_diff` (crate-private) |

`xdl_diff` and `xdl_call_hunk_func` need `xdl_get_hunk` and
`xdl_emit_diff` from `xemit.c`, so they were ported with it (see `xemit`).
`do_diff` returns
`Result<Env, xdiff::Error>`: histogram diff can fail (see below).
`change_compact` already does the histogram re-diff, which is a Myers diff.

Kept from git:

- When `change_compact` runs on the new file, its histogram re-diff diffs
  the new file's range against the old file's, as git's
  `xe.xdf1 = *xdf; xe.xdf2 = *xdfo` does. Myers' diff is not symmetric,
  so swapping the sides back would change the output.
- The re-diff uses only the diff flags without the algorithm bits, not
  the caller's ignore filters or anchors, as git builds a fresh
  `xpparam_t`.
- The weights and limits of the indent heuristic, and the cost limits of
  `xdl_split`.

Where Rust differs from git:

- The K vectors are zeroed when allocated. Git leaves them uninitialized
  but never reads an entry it has not written.
- The lines' classes are copied in `reference_index` order before the
  search, instead of going through `reference_index` on each comparison.
- A broken group sync, which git reports with `BUG`, panics.
- `ignore_regex` takes predicates. Callers that implement `-I` compile
  those patterns with the `regex` crate (`plan/regexp.md`). Git compiles
  `-I` patterns with `REG_EXTENDED | REG_NEWLINE` and matches each line
  with its newline.

## `xpatience`

`rust/inkwell/tests/xdiff_patience.rs` compares the changed lines after
`xdl_do_diff` with `XDF_PATIENCE_DIFF` on 4 000 file pairs, with whitespace
flags and with zero to two anchors. Two thirds of the pairs have numbered
lines that occur once in each file, moved about locally, dropped, added and
repeated among pool lines, so that unique common lines exist. The rest come
from `file_pair`. The anchors include prefixes of several lines (`u1`), an
empty anchor, and one spanning a newline. With temporary prints, the test
was seen to take every branch: anchors kept over a longer sequence,
anchors that shorten it, the Myers fallback, and ranges with no common
line.

| Git | Rust |
|---|---|
| `xdl_do_patience_diff` | `patience::do_patience_diff`, called by `do_diff` |
| `xpp->anchors`, `anchors_nr` | `Params::anchors` |
| `struct hashmap`, `fill_hashmap`, `insert_record` | private `Unique`, `fill` |
| `struct entry` (`line1`, `line2`, `previous`) | private `Entry`; `line2` is `Line2::{None, At, NonUnique}` |
| `find_longest_common_sequence`, `binary_search` | private `longest_common_sequence`, with `partition_point` |
| `walk_common_sequence`, `patience_diff`, `fall_back_to_classic_diff` | private functions of the same names |

Kept from git:

- An anchor is a prefix of the rest of the second file from the line,
  not only of the line: git's `strncmp` on the record pointer reads past
  the line's newline. So `u3\nu4` anchors a `u3` followed by `u4`, and an
  empty anchor matches every line.
- An anchor fixes its place in the sequence. Later lines cannot replace it
  or anything before it, and it cuts the sequence back to end with it.
- The fallback is a Myers diff with only the non-algorithm flags.

Where Rust differs from git:

- Git's open-addressing table at `(class * 2) % (2 * count1)` becomes a
  `HashMap` from class to entry. The table never fills and only equal
  classes match, and the entries keep the order in which their class
  first occurs in the first file, which is the order git's `next` list
  has. So the result is the same.
- The sequence comes back as a `Vec` of `(line1, line2)` pairs instead of
  a list relinked through `next`.

## `xhistogram`

`rust/inkwell/tests/xdiff_histogram.rs` compares the changed lines after
`xdl_do_diff` with `XDF_HISTOGRAM_DIFF`, and again after both
`xdl_change_compact` passes, which re-diff merged groups. It runs 4 052
pairs: `file_pair` and `unique_pair` with whitespace and indent flags, and
pairs whose lines all occur more than 64 times, which fall back to Myers'
diff. Two more pairs pin git's failure (below): 64 colliding lines diff,
65 make both git and the port fail.

| Git | Rust |
|---|---|
| `xdl_do_histogram_diff` | `histogram::do_histogram_diff`, called by `do_diff` |
| `struct histindex` | private `Index` |
| `struct record` (`chastore_t`) | private `Rec` in a `Vec`, linked by index |
| `records`, `line_map`, `next_ptrs` | `Index::buckets`, `line_map`, `next_ptrs` |
| `struct region` | private `Region` |
| `scanA`, `try_lcs`, `find_lcs`, `histogram_diff` | `Index::scan_a`, `Index::try_lcs`, `find_lcs`, `histogram_diff` |
| `fall_back_to_classic_diff` | `fall_back_diff` with the algorithm flags cleared |
| return -1 | `Err(xdiff::Error::HistogramChain)` or `Err(Error::TooManyLines)` |

Kept from git:

- **Histogram diff fails when a bucket of its table chains 64 different
  lines.** `scanA` returns -1, so `xdl_do_diff` and `xdl_diff` fail, and
  git reports that it cannot generate the diff. The table has
  `1 << hashbits(count1)` buckets and puts class `v` in bucket
  `(v + (v >> bits)) & mask` (`XDL_HASHLONG`). Classes are numbered across
  both files, so a short range late in a long file can collide. For
  example, 65 lines with classes `128k + 64 - k` after 8 193 distinct
  lines all fall in bucket 64. The port keeps git's buckets and chains so
  that it fails exactly when git does, as `Error::HistogramChain`.
- Lines count from 1, with 0 meaning none in `next_ptrs` and in an empty
  `Region`, as in git.
- A range whose common runs all count more than 64 goes to Myers' diff.
  So does a range in which every common line is that frequent.
- The second half is handled by looping (git's `goto redo`), and the first
  half by recursion.

Where Rust differs from git:

- `fall_back_diff` no longer goes through `do_diff`: its flags never
  select an algorithm, so it prepares the ranges and runs Myers' diff
  itself and cannot fail.

## `xemit`

`rust/inkwell/tests/xdiff_emit.rs` runs `xdl_diff` and `diffi::diff` or
`diffi::diff_hunks` on 6 000 pairs and compares every callback, in order.
The pairs come from `file_pair`, `unique_pair`, and C-like files with
function lines, blank lines and over-long lines. The settings vary:

- the three algorithms and the indent heuristic;
- `IGNORE_BLANK_LINES`, the ignore regex, and `-w`;
- context lengths 0 to 5 and inter-hunk context 0 to 4;
- `FUNCNAMES`, `FUNCCONTEXT` and `NO_HUNK_HDR`;
- the default function finder and a custom one;
- three outputs: formatted header lines, `out_hunk`, and `hunk_func`.

With temporary prints, the test was seen to take every `goto` of
`xdl_emit_diff`: an appended whole function, ignored changes shown after
all, and joining the next change. It also took every branch of
`xdl_get_hunk` for ignored changes, a function name kept from an earlier
hunk, and one cut to 80 bytes.

| Git | Rust |
|---|---|
| `xdemitconf_t` | `emit::EmitConf` (`ctxlen`, `interhunkctxlen`, `flags`, `find_func`) |
| `XDL_EMIT_FUNCNAMES`, `XDL_EMIT_NO_HUNK_HDR`, `XDL_EMIT_FUNCCONTEXT` | `emit::FUNCNAMES`, `emit::NO_HUNK_HDR`, `emit::FUNCCONTEXT` |
| `find_func_t`, `find_func_priv` | `emit::FindFunc`, `&dyn Fn(&[u8], &mut [u8]) -> Option<usize>` (a closure carries its own data) |
| `xdl_get_hunk(&xscr, xecfg)` | `emit::get_hunk(script, start, conf) -> Option<(first, last)>` |
| `xdl_emit_diff` | `emit::emit_diff` |
| `def_ff`, `match_func_rec`, `is_func_rec`, `get_func_line`, `is_empty_rec`, `xdl_emit_record` | private functions of the same names |
| `struct func_line` | private `FuncLine` |
| `xdl_diff` with `hunk_func == NULL` | `diffi::diff(data1, data2, params, conf, ecb)` |
| `xdl_diff` with a `hunk_func`, `xdl_call_hunk_func` | `diffi::diff_hunks(data1, data2, params, conf, hunk_func)` |
| `xdl_diff` returning -1 | `Err(DiffError::Diff(_))` or `Err(DiffError::Emit(_))` |

Kept from git:

- The function name of a hunk header is the nearest function line above
  the hunk, searched back only to the previous hunk's start. If none is
  found, the previous hunk's name stays.
- The name goes through an 80-byte buffer, and the default finder trims
  trailing whitespace after cutting the line to fit.
- `is_func_rec` calls the finder with a one-byte buffer, so a custom
  finder sees the same buffer sizes as in git.
- Context lengths are checked, and a negative one panics where git calls
  `BUG`. `2 * ctxlen + interhunkctxlen` saturates.

Where Rust differs from git:

- The two kinds of `xdl_diff` output are two functions, `diff` taking an
  `Emit` and `diff_hunks` taking a closure, instead of one function that
  checks whether `hunk_func` is set.

## `xmerge`

`rust/inkwell/tests/xdiff_merge.rs` runs `xdl_merge` and `merge::merge` on
8 000 merges and compares the conflict count and the merged bytes. The
settings vary:

- every level, favor and style;
- marker sizes 0, 3 and 10;
- names that are missing, empty or set;
- Myers, patience and histogram diff, and `-b`.

The ancestor and both sides come from a small pool with marker-like lines
(`--`). Some edits are the same on both sides, some files use CR LF in all
or only one of the three files, and some lack a final newline. The test
fails unless more than 1 000 merges have conflicts. With temporary prints,
it was seen to take every path:

- joining hunks of different modes;
- conflicts that refinement splits or finds identical;
- both kinds of joined conflicts;
- zdiff3 trimming;
- CR LF markers.

| Git | Rust |
|---|---|
| `xdl_merge` | `merge::merge(orig, mf1, mf2, xmp) -> Result<Merged, Error>` |
| return value (conflict count), `mmfile_t *result` | `Merged { result, conflicts }` |
| `xmparam_t` | `merge::MergeParams` |
| `marker_size` (`<= 0` for the default) | `marker_size: usize` (0 for the default) |
| `level`: `XDL_MERGE_MINIMAL` ... `XDL_MERGE_ZEALOUS_ALNUM` | `merge::Level` |
| `favor`: 0, `XDL_MERGE_FAVOR_OURS`, `_THEIRS`, `_UNION` | `Option<merge::Favor>` |
| `style`: 0, `XDL_MERGE_DIFF3`, `XDL_MERGE_ZEALOUS_DIFF3` | `merge::Style` |
| `ancestor`, `file1`, `file2` | `Option<&[u8]>`; `None` and empty both mean no name |
| `DEFAULT_CONFLICT_MARKER_SIZE` | `merge::DEFAULT_CONFLICT_MARKER_SIZE` |
| `xdmerge_t` list, `mode` 0 to 4 | private `Hunk` in a `Vec`; `CONFLICT`, `TAKE_FIRST`, `TAKE_SECOND`, `IDENTICAL` |
| `xdl_do_merge`, `xdl_append_merge`, `xdl_merge_cmp_lines` | private `do_merge`, `append_merge`, `same_lines` |
| `xdl_refine_conflicts`, `xdl_refine_zdiff3_conflicts` | private functions of the same names |
| `xdl_simplify_non_conflicts`, `xdl_merge_two_conflicts`, `lines_contain_alnum` | private `simplify_non_conflicts`, `lines_contain_alnum` |
| `xdl_fill_merge_buffer`, `fill_conflict_hunk`, `xdl_recs_copy`, `xdl_orig_copy` | private `fill_merge_buffer`, `fill_conflict_hunk`, `recs_copy` |
| `is_eol_crlf`, `is_cr_needed` | private, with `Option<bool>` for git's -1, 0, 1 |
| `xdl_cleanup_merge` | counting `CONFLICT` hunks; `Drop` frees |

Kept from git:

- **A favored side turns each conflict into a resolved hunk while writing
  the result, so a favored merge reports 0 conflicts.**
- If one side has no changes, the result is the other side, byte for byte.
- Identical changes on both sides are not hunks: the first side's lines
  are copied between hunks. A conflict found identical by refinement
  (mode 4) is skipped the same way.
- Refinement diffs the two sides of a conflict with the caller's full
  parameters, algorithm and anchors included, so a histogram failure
  fails the merge. Diff3 styles cap the level at `Eager`. Zealous diff3
  only trims lines shared at the ends.
- Joins: conflicts with at most 3 lines between are joined, and with
  `ZealousAlnum` also those with only lines without letters or digits
  between.
- Line endings: a line added inside a conflict and the marker lines end
  in CR LF if the line before the hunk in the first side, the second side
  and the ancestor's first line all agree on it. An undecided answer
  passes to the next one, and a final undecided one means LF. A union
  adds the missing newline only after the first side.
- Conflict markers are `size` copies of `<`, `|`, `=` or `>`, then a space
  and the name if there is one.

Where Rust differs from git:

- Git measures the result in one pass and writes it in a second. The port
  writes it once into a `Vec`.
- Hunks that refinement splits off get the ancestor range of the conflict
  they came from. Git leaves `i0` and `chg0` uninitialized there, but
  never reads them: only the diff3 styles show the ancestor, and they do
  not refine that way.
