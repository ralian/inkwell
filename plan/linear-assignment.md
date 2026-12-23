# Git `linear-assignment`

Git's `linear-assignment.c` solves the assignment problem: given an `n` by
`n` cost matrix, pair each column with a different row so that the total
cost is as small as possible. It uses Jonker and Volgenant's shortest
augmenting path algorithm (*Computing* 38(4), 1987). Its only caller is
`get_correspondences` in `range-diff.c`, which pairs the commits of two
ranges. `inkwell::linear_assignment` follows git's code step for step, so
equal costs are broken the same way.

`rust/inkwell/tests/linear_assignment.rs` sends 4000 random matrices (sizes
0 to 10; costs up to 2, 5, 100 or `COST_MAX`) and 1500 matrices built like
`range-diff`'s through both git's code and a patched copy that has the fix
described below. Rust must:

- give exactly the patched C's result;
- give exactly git's result whenever git's is a valid assignment;
- give a valid assignment of minimum total cost, checked by brute force up
  to size 8.

## API

| Git | Rust |
|---|---|
| `compute_assignment(n, n, cost, column2row, row2column)` | `linear_assignment::compute_assignment(n, cost)` |
| `column2row`, `row2column` | `Assignment::column_to_row`, `Assignment::row_to_column` |
| `COST_MAX` | `linear_assignment::COST_MAX` |
| `cost[j + column_count * i]` | `cost[j + n * i]` (same layout) |

## Where Rust differs from git

### Git's search can return an invalid assignment

In the augmentation step, git looks for an unassigned column among the
columns already at the minimum distance:

```c
for (k = low; k < up; k++)
	if (column2row[col[k]] == -1)
		goto update;
```

It jumps to `update` without setting `j = col[k]`. `update` then
augments along `j`, which still holds the last column the loop before it
scanned. The result is not a permutation: a column is left unassigned
(`-1`), and some row's column does not point back to it. Rust uses the
column it found, which is the original algorithm.

From the test's matrices:

| Matrices | Count | Invalid from git | Commit pairs changed |
|---|---|---|---|
| random | 4000 | 130 (3%) | n/a |
| built like `range-diff`'s | 1500 | 1112 (74%) | 206 (14%) |

"Commit pairs changed" counts matrices where the pairs `range-diff` reads
back (an old commit with a new commit, not padding) differ from the
minimum-cost pairing. `range-diff`'s matrices hit the bug often because
their padding block (pairing a dummy with a dummy) is all zeros, so many
costs are equal. In none of these cases did git pair two old commits with
the same new commit, so its output stays consistent; it is just not always
the cheapest pairing. Apart from these cases, the results are identical.

The test fails if the buggy code is no longer in `git/linear-assignment.c`,
or if git stops producing invalid results, so the docs can be updated.

### Square matrices only

Git's function takes separate column and row counts, but it only works for
square matrices. With more rows than columns it can loop forever or
crash, and with more columns than rows its two result arrays can disagree.
`range-diff` always passes a square matrix, so Rust takes one size `n` and
panics if `cost` does not hold `n * n` values.

### Results are indices

Every column and row is always assigned, so the results are `Vec<usize>`,
not `int` arrays with `-1` for unassigned. For `n` of 0 or 1 the results are
the same as git's.
