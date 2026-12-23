//! Minimum-cost assignment, matching `git/linear-assignment.c`.
//!
//! The same matrices go through git's `compute_assignment` twice: as it is,
//! and with the fix `inkwell::linear_assignment` makes, patched into the
//! source at test time. Rust must match the patched C exactly, and must
//! match git wherever git's result is a valid assignment.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{Rng, git_dir};
use inkwell::linear_assignment::{Assignment, COST_MAX, compute_assignment};

/// Reads `n cost...` cases from stdin and prints `column2row | row2column`
/// for each.
const C_PROGRAM: &str = r#"#include "git-compat-util.h"
#include "linear-assignment.h"

NORETURN void die(const char *err UNUSED, ...)
{
	abort();
}

NORETURN void BUG_fl(const char *file UNUSED, int line UNUSED,
		     const char *fmt UNUSED, ...)
{
	abort();
}

void *xmalloc(size_t size)
{
	void *p = malloc(size ? size : 1);

	if (!p)
		abort();
	return p;
}

int main(void)
{
	int n, k;

	while (scanf("%d", &n) == 1) {
		int *cost = xmalloc(sizeof(int) * n * n);
		int *c2r = xmalloc(sizeof(int) * n);
		int *r2c = xmalloc(sizeof(int) * n);

		for (k = 0; k < n * n; k++)
			if (scanf("%d", &cost[k]) != 1)
				return 1;
		compute_assignment(n, n, cost, c2r, r2c);
		for (k = 0; k < n; k++)
			printf("%d ", c2r[k]);
		printf("|");
		for (k = 0; k < n; k++)
			printf(" %d", r2c[k]);
		printf("\n");
		free(cost);
		free(c2r);
		free(r2c);
	}
	return 0;
}
"#;

/// The early exit in git's search that leaves `j` at the last column
/// scanned, and the same exit using the column it found.
const BUGGY_EXIT: &str = "\t\t\tfor (k = low; k < up; k++)
				if (column2row[col[k]] == -1)
					goto update;";
const FIXED_EXIT: &str = "\t\t\tfor (k = low; k < up; k++)
				if (column2row[col[k]] == -1) {
					j = col[k];
					goto update;
				}";

/// git's assignment: `column2row` and `row2column`, -1 for unassigned.
type CResult = (Vec<i32>, Vec<i32>);

fn build(name: &str, solver: &Path) -> PathBuf {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let src = tmp.join(format!("{name}.c"));
    let bin = tmp.join(name);
    std::fs::write(&src, C_PROGRAM).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    let out = Command::new(&cc)
        .arg(format!("-I{}", git_dir().display()))
        .arg("-o")
        .arg(&bin)
        .arg(&src)
        .arg(solver)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {cc}: {e}"));
    assert!(
        out.status.success(),
        "{cc} failed to compile {name}:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    bin
}

fn run(bin: &Path, cases: &[(usize, Vec<i32>)]) -> Vec<CResult> {
    let input: String = cases
        .iter()
        .map(|(n, cost)| {
            let costs: Vec<String> = cost.iter().map(i32::to_string).collect();
            format!("{n} {}\n", costs.join(" "))
        })
        .collect();
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run linear-assignment probe");
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(out.status.success(), "{} failed", bin.display());
    let parse =
        |s: &str| -> Vec<i32> { s.split_whitespace().map(|x| x.parse().unwrap()).collect() };
    let results: Vec<CResult> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let (c2r, r2c) = line.split_once('|').unwrap();
            (parse(c2r), parse(r2c))
        })
        .collect();
    assert_eq!(results.len(), cases.len());
    results
}

fn as_c(a: &Assignment) -> CResult {
    let c = |v: &[usize]| v.iter().map(|&x| x as i32).collect();
    (c(&a.column_to_row), c(&a.row_to_column))
}

/// Whether `column2row` is a permutation and `row2column` its inverse.
fn is_valid((c2r, r2c): &CResult) -> bool {
    let n = c2r.len();
    c2r.iter()
        .enumerate()
        .all(|(j, &i)| usize::try_from(i).is_ok_and(|i| i < n && r2c[i] == j as i32))
}

fn total(n: usize, cost: &[i32], c2r: &[usize]) -> i64 {
    c2r.iter()
        .enumerate()
        .map(|(j, &i)| i64::from(cost[j + n * i]))
        .sum()
}

/// The minimum total cost, by dynamic programming over sets of rows.
fn optimum(n: usize, cost: &[i32]) -> i64 {
    let mut best = vec![i64::MAX; 1 << n];
    best[0] = 0;
    for mask in 0..(1usize << n) {
        let j = mask.count_ones() as usize;
        if j == n || best[mask] == i64::MAX {
            continue;
        }
        for i in (0..n).filter(|i| mask & (1 << i) == 0) {
            let next = mask | (1 << i);
            best[next] = best[next].min(best[mask] + i64::from(cost[j + n * i]));
        }
    }
    best[(1 << n) - 1]
}

fn random_cases(rng: &mut Rng) -> Vec<(usize, Vec<i32>)> {
    let ranges = [2, 5, 100, COST_MAX as usize];
    (0..4000)
        .map(|k| {
            let n = rng.below(11);
            let hi = ranges[k % ranges.len()];
            (n, (0..n * n).map(|_| rng.below(hi + 1) as i32).collect())
        })
        .collect()
}

/// Matrices built the way `get_correspondences` in `range-diff.c` builds
/// them, for `a` old and `b` new commits.
fn range_diff_cases(rng: &mut Rng) -> Vec<(usize, Vec<i32>)> {
    (0..1500)
        .map(|_| {
            let (a, b) = (1 + rng.below(6), 1 + rng.below(6));
            let n = a + b;
            let exact: Vec<Option<usize>> = (0..a)
                .map(|_| (rng.below(3) == 0).then(|| rng.below(b)))
                .collect();
            let b_matched = |j: usize| exact.contains(&Some(j));
            let creation = |rng: &mut Rng| (rng.below(400) * 60 / 100) as i32;
            let mut cost = vec![0; n * n];
            for (i, m) in exact.iter().enumerate() {
                for j in 0..b {
                    cost[i + n * j] = match m {
                        Some(mj) if *mj == j => 0,
                        None if !b_matched(j) => rng.below(400) as i32,
                        _ => COST_MAX,
                    };
                }
                let c = if m.is_none() { creation(rng) } else { COST_MAX };
                (b..n).for_each(|j| cost[i + n * j] = c);
            }
            for j in 0..b {
                let c = if b_matched(j) {
                    COST_MAX
                } else {
                    creation(rng)
                };
                (a..n).for_each(|i| cost[i + n * j] = c);
            }
            (n, cost)
        })
        .collect()
}

#[test]
fn matches_git_with_the_search_fix() {
    let git = git_dir();
    let solver = git.join("linear-assignment.c");
    let source = std::fs::read_to_string(&solver).unwrap();
    assert_eq!(
        source.matches(BUGGY_EXIT).count(),
        1,
        "git's search exit changed; check whether the fix is still needed"
    );
    let patched = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("linear-assignment-fixed.c");
    std::fs::write(&patched, source.replace(BUGGY_EXIT, FIXED_EXIT)).unwrap();

    let git_bin = build("linear_assignment_git", &solver);
    let fixed_bin = build("linear_assignment_fixed", &patched);

    let mut rng = Rng::new(0x2545_f491_4f6c_dd1d);
    for (kind, cases) in [
        ("random", random_cases(&mut rng)),
        ("range-diff", range_diff_cases(&mut rng)),
    ] {
        let git_results = run(&git_bin, &cases);
        let fixed_results = run(&fixed_bin, &cases);
        let mut git_invalid = 0;
        for (((n, cost), git), fixed) in cases.iter().zip(&git_results).zip(&fixed_results) {
            let rust = compute_assignment(*n, cost);
            let rust_c = as_c(&rust);
            let case = format!("{kind} n={n} cost={cost:?}");
            assert_eq!(&rust_c, fixed, "{case}: differs from fixed C");
            assert!(is_valid(&rust_c), "{case}: not a permutation");
            if is_valid(git) {
                assert_eq!(&rust_c, git, "{case}: differs from git");
            } else {
                git_invalid += 1;
            }
            if *n <= 8 {
                assert_eq!(
                    total(*n, cost, &rust.column_to_row),
                    optimum(*n, cost),
                    "{case}: not minimal"
                );
            }
        }
        eprintln!(
            "{kind}: {} matrices, git gave {git_invalid} invalid assignments",
            cases.len()
        );
        if kind == "random" {
            assert!(
                git_invalid > 0,
                "git's bug no longer shows; update the docs"
            );
        }
    }
}

#[test]
fn trivial_sizes() {
    let empty = compute_assignment(0, &[]);
    assert!(empty.column_to_row.is_empty() && empty.row_to_column.is_empty());
    let one = compute_assignment(1, &[7]);
    assert_eq!((one.column_to_row, one.row_to_column), (vec![0], vec![0]));
}

#[test]
#[should_panic(expected = "cost must be an 3 by 3 matrix")]
fn wrong_size_panics() {
    compute_assignment(3, &[0; 8]);
}
