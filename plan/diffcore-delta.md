# Git `diffcore-delta` and the Rust standard library

Git's `diffcore-delta.c` estimates how much of one blob is copied into
another, for rename and break detection. It cuts each buffer into spans that
end at a newline or after 64 bytes, counts the bytes of each span under a
hash, and compares the counts. `rust/inkwell` gives the same counts, in
`inkwell::diff`.

`rust/inkwell/tests/diffcore_delta.rs` compares `src_copied` and
`literal_added` with git's for text, binary and mixed pairs. The probe stubs
`diff_filespec_is_binary`, so git's attribute lookup stays out of the test.

## API

| Git | Rust |
|---|---|
| `struct spanhash_top`, `hash_chars` | `diff::SpanCounts::new(data, is_text)` |
| `diffcore_count_changes` | `diff::count_changes(&src, &dst) -> Changes` |
| `src_copied`, `literal_added` out parameters | `Changes { src_copied, literal_added }` |
| `src_count_p`, `dst_count_p` caches | the caller keeps the `SpanCounts` |
| `struct repository`, `struct diff_filespec` | the buffer and `is_text`; the caller decides binary-ness |

## Standard library replacements

| Git | Rust |
|---|---|
| open-addressing `spanhash` table, `spanhash_rehash`, `INITIAL_FREE` | `HashMap<u32, usize>` |
| `QSORT` and the sorted merge in `diffcore_count_changes` | `src_copied` is the sum of `min(src, dst)` per hash; `literal_added` is the destination total minus `src_copied` |
| byte loop that skips the CR of CRLF in text | `split_inclusive` on `\n` and `strip_suffix(b"\r\n")` |
| span cut at 64 bytes | `chunks(64)` |
| hash accumulators | `fold` |

The merge needs no sort: both span lists have unique hashes, so a hash the
source lacks adds its whole count to `literal_added`. One that both have adds
whatever the destination has beyond the source.

## Differences

Git counts with `unsigned int` and reads `size` into one, so it wraps on
blobs of 4 GiB or more. Rust counts with `usize`. The results are the same
below that size.
