//! Minimum-cost assignment, from `git/linear-assignment.c` and
//! `git/linear-assignment.h`.
//!
//! Git's solver is Jonker and Volgenant's shortest augmenting path
//! algorithm (*Computing* 38(4), 1987). `range-diff` uses it to pair the
//! commits of two ranges. This is the same algorithm, step for step, so
//! ties are broken the same way and the pairing matches git's.
//! `plan/linear-assignment.md` lists the correspondence.
//!
//! # Warning
//!
//! **This fixes a bug in git, so results can differ from git's.** When the
//! search finds an unassigned column among those already at the minimum
//! distance, git augments along the last column it scanned instead of the
//! one it found. The result is then not a permutation: some column is left
//! unassigned and some row's column does not point back to it. Matrices
//! with many equal costs hit this, and `range-diff`'s do, because their
//! padding block is all zeros. Sometimes this changes which commits git
//! pairs. Here the found column is used, and the result is always a
//! minimum-cost permutation. Whenever git's result is a valid assignment,
//! this one is identical. `plan/linear-assignment.md` gives the numbers.

/// The largest cost a matrix should hold (`COST_MAX`), so that sums of
/// costs cannot overflow an `i32`. `range-diff` uses it for pairs that must
/// not match.
pub const COST_MAX: i32 = 1 << 16;

/// A one-to-one pairing of columns and rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assignment {
    /// The row each column is assigned to (`column2row`).
    pub column_to_row: Vec<usize>,
    /// The column each row is assigned to (`row2column`).
    pub row_to_column: Vec<usize>,
}

/// Assign each of `n` columns to a different row so that the total cost is
/// as small as possible (`compute_assignment(n, n, ...)`).
///
/// Git's `compute_assignment` also takes a different number of rows and
/// columns, but its only caller passes a square matrix, and for many
/// rectangular ones git loops forever, crashes, or returns arrays that
/// disagree, so only the square case is here.
///
/// # Arguments
///
/// * `n`: the number of columns, which is also the number of rows.
/// * `cost`: `n * n` costs, row by row: the cost of assigning column `j` to
///   row `i` is `cost[j + n * i]`. Costs should be from 0 to [`COST_MAX`].
///
/// # Panics
///
/// If `cost` does not hold `n * n` values.
pub fn compute_assignment(n: usize, cost: &[i32]) -> Assignment {
    assert_eq!(cost.len(), n * n, "cost must be an {n} by {n} matrix");
    if n < 2 {
        return Assignment {
            column_to_row: vec![0; n],
            row_to_column: vec![0; n],
        };
    }

    let mut s = Solver::new(n, cost);
    s.column_reduction();
    let free = s.reduction_transfer();
    if !free.is_empty() {
        let free = s.augmenting_row_reduction(free);
        free.into_iter().for_each(|row| s.augment(row));
    }
    Assignment {
        column_to_row: s.column2row.iter().map(|&i| index(i)).collect(),
        row_to_column: s.row2column.iter().map(|&j| index(j)).collect(),
    }
}

/// Assignments use git's encoding while the solver runs: -1 for none, and
/// during the first two steps `-2 - j` for a row that more than one column
/// wanted.
const NONE: isize = -1;

fn index(i: isize) -> usize {
    usize::try_from(i).expect("every column and row is assigned")
}

struct Solver<'a> {
    n: usize,
    cost: &'a [i32],
    v: Vec<i32>,
    column2row: Vec<isize>,
    row2column: Vec<isize>,
}

impl<'a> Solver<'a> {
    fn new(n: usize, cost: &'a [i32]) -> Self {
        Solver {
            n,
            cost,
            v: vec![0; n],
            column2row: vec![NONE; n],
            row2column: vec![NONE; n],
        }
    }

    fn cost(&self, j: usize, i: usize) -> i32 {
        self.cost[j + self.n * i]
    }

    fn reduced(&self, j: usize, i: usize) -> i32 {
        self.cost(j, i) - self.v[j]
    }

    fn column_reduction(&mut self) {
        for j in (0..self.n).rev() {
            let i1 = (0..self.n)
                .min_by_key(|&i| self.cost(j, i))
                .expect("n >= 2");
            self.v[j] = self.cost(j, i1);
            if self.row2column[i1] == NONE {
                self.row2column[i1] = j as isize;
                self.column2row[j] = i1 as isize;
            } else {
                if self.row2column[i1] >= 0 {
                    self.row2column[i1] = -2 - self.row2column[i1];
                }
                self.column2row[j] = NONE;
            }
        }
    }

    /// Returns the rows no column chose.
    fn reduction_transfer(&mut self) -> Vec<usize> {
        let mut free = Vec::new();
        for i in 0..self.n {
            let j1 = self.row2column[i];
            if j1 == NONE {
                free.push(i);
            } else if j1 < NONE {
                self.row2column[i] = -2 - j1;
            } else {
                let j1 = j1 as usize;
                let min = std::iter::once(usize::from(j1 == 0))
                    .chain((1..self.n).filter(|&j| j != j1))
                    .map(|j| self.reduced(j, i))
                    .min()
                    .expect("n >= 2");
                self.v[j1] -= min;
            }
        }
        free
    }

    /// Two passes that assign free rows cheaply where they can. Returns the
    /// rows still free.
    fn augmenting_row_reduction(&mut self, mut free: Vec<usize>) -> Vec<usize> {
        for _ in 0..2 {
            let saved = free.len();
            let mut kept = 0;
            let mut k = 0;
            while k < saved {
                let i = free[k];
                k += 1;
                let (mut j1, mut u1) = (0, self.reduced(0, i));
                let (mut j2, mut u2) = (None, i32::MAX);
                for j in 1..self.n {
                    let c = self.reduced(j, i);
                    if u2 > c {
                        if u1 < c {
                            (u2, j2) = (c, Some(j));
                        } else {
                            (u2, j2) = (u1, Some(j1));
                            (u1, j1) = (c, j);
                        }
                    }
                }
                let j2 = j2.unwrap_or_else(|| {
                    u2 = u1;
                    j1
                });

                let mut i0 = self.column2row[j1];
                if u1 < u2 {
                    self.v[j1] -= u2 - u1;
                } else if i0 >= 0 {
                    j1 = j2;
                    i0 = self.column2row[j1];
                }
                if i0 >= 0 {
                    if u1 < u2 {
                        k -= 1;
                        free[k] = i0 as usize;
                    } else {
                        free[kept] = i0 as usize;
                        kept += 1;
                    }
                }
                self.row2column[i] = j1 as isize;
                self.column2row[j1] = i as isize;
            }
            free.truncate(kept);
        }
        free
    }

    /// Assign the free row `i1` along a shortest augmenting path.
    fn augment(&mut self, i1: usize) {
        let n = self.n;
        let mut d: Vec<i32> = (0..n).map(|j| self.reduced(j, i1)).collect();
        let mut pred = vec![i1; n];
        let mut col: Vec<usize> = (0..n).collect();
        let (mut low, mut up) = (0, 0);

        let (last, min, mut j) = 'search: loop {
            let last = low;
            let mut min = d[col[up]];
            up += 1;
            let start = up;
            for k in start..n {
                let j = col[k];
                let c = d[j];
                if c <= min {
                    if c < min {
                        up = low;
                        min = c;
                    }
                    col[k] = col[up];
                    col[up] = j;
                    up += 1;
                }
            }
            if let Some(&j) = col[low..up].iter().find(|&&j| self.column2row[j] == NONE) {
                break 'search (last, min, j);
            }

            while low != up {
                let j1 = col[low];
                low += 1;
                let i = self.column2row[j1] as usize;
                let u1 = self.reduced(j1, i) - min;
                let start = up;
                for k in start..n {
                    let j = col[k];
                    let c = self.reduced(j, i) - u1;
                    if c < d[j] {
                        d[j] = c;
                        pred[j] = i;
                        if c == min {
                            if self.column2row[j] == NONE {
                                break 'search (last, min, j);
                            }
                            col[k] = col[up];
                            col[up] = j;
                            up += 1;
                        }
                    }
                }
            }
        };

        for &j1 in &col[..last] {
            self.v[j1] += d[j1] - min;
        }

        loop {
            let i = pred[j];
            self.column2row[j] = i as isize;
            let next = std::mem::replace(&mut self.row2column[i], j as isize);
            if i == i1 {
                break;
            }
            j = index(next);
        }
    }
}
