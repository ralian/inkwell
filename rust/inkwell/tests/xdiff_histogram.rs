//! xdiff's histogram diff, matching `git/xdiff/xhistogram.c`.

mod common;

use common::Rng;
use common::xdiff::{assert_same, build, file_pair, hex, run, unhex, unique_pair};
use inkwell::xdiff::diffi::{change_compact, do_diff};
use inkwell::xdiff::{
    Env, Error, HISTOGRAM_DIFF, IGNORE_WHITESPACE, IGNORE_WHITESPACE_CHANGE, INDENT_HEURISTIC,
    Params,
};

const MAIN: &str = r#"
static void put_changed(xdfenv_t *xe)
{
	size_t i;

	printf(" ");
	for (i = 0; i < xe->xdf1.nrec; i++)
		printf("%d", xe->xdf1.changed[i]);
	printf(" ");
	for (i = 0; i < xe->xdf2.nrec; i++)
		printf("%d", xe->xdf2.changed[i]);
}

int main(void)
{
	char *line;

	while ((line = next_line())) {
		xpparam_t xpp = { 0 };
		xdfenv_t xe;
		mmfile_t mf1, mf2;
		size_t n1, n2;

		xpp.flags = num(&line);
		mf1.ptr = unhex(&line, &n1);
		mf1.size = n1;
		mf2.ptr = unhex(&line, &n2);
		mf2.size = n2;
		if (xdl_do_diff(&mf1, &mf2, &xpp, &xe) < 0) {
			printf(" ERR\n");
			continue;
		}
		put_changed(&xe);
		if (xdl_change_compact(&xe.xdf1, &xe.xdf2, xpp.flags) < 0 ||
		    xdl_change_compact(&xe.xdf2, &xe.xdf1, xpp.flags) < 0)
			return 1;
		put_changed(&xe);
		printf("\n");
		xdl_free_env(&xe);
	}
	return 0;
}
"#;

fn put_changed(out: &mut String, env: &Env) {
    let bits = |c: &[bool]| {
        c.iter()
            .map(|&b| if b { '1' } else { '0' })
            .collect::<String>()
    };
    out.push_str(&format!(
        " {} {}",
        bits(env.file1.changed_lines()),
        bits(env.file2.changed_lines())
    ));
}

fn rust_case(case: &str) -> String {
    let t: Vec<&str> = case.split(' ').collect();
    let flags: u64 = t[0].parse().unwrap();
    let (a, b) = (unhex(t[1]), unhex(t[2]));
    let params = Params {
        flags,
        ..Params::default()
    };
    let mut env = match do_diff(&a, &b, &params) {
        Ok(env) => env,
        Err(Error::HistogramChain) => return " ERR".to_owned(),
        Err(e) => panic!("{e}"),
    };
    let mut out = String::new();
    put_changed(&mut out, &env);
    let Env { file1, file2 } = &mut env;
    change_compact(file1, file2, flags);
    change_compact(file2, file1, flags);
    put_changed(&mut out, &env);
    out.trim_end().to_owned()
}

/// Files that share 8 193 distinct lines, after which the first has
/// `colliding` copies of lines whose classes, `128k + 64 - k`, all fall in
/// bucket 64 of the 128-bucket table histogram diff builds for that tail.
/// From 65 such lines, git gives up on the diff.
fn collision_pair(colliding: usize) -> (Vec<u8>, Vec<u8>) {
    let common: Vec<u8> = (0..8193)
        .flat_map(|i| format!("L{i}\n").into_bytes())
        .collect();
    let mut a = common.clone();
    for k in 0..colliding {
        a.extend(format!("L{}\n", 128 * k + 64 - k).into_bytes());
    }
    // Keep the tail at 65 lines, so the table has 128 buckets either way.
    for i in colliding..65 {
        a.extend(format!("pad{i}\n").into_bytes());
    }
    let mut b = common;
    b.extend(b"new\n");
    (a, b)
}

#[test]
fn matches_git() {
    let flag_sets = [
        0,
        INDENT_HEURISTIC,
        IGNORE_WHITESPACE,
        IGNORE_WHITESPACE_CHANGE,
    ];
    let mut rng = Rng::new(0x4157_0624);
    let mut cases = Vec::new();
    for i in 0..4000 {
        let (a, b) = match i % 2 {
            0 => file_pair(&mut rng, if i % 40 == 0 { 300 } else { 60 }),
            _ => unique_pair(&mut rng, if i % 50 == 1 { 400 } else { 30 }),
        };
        let flags = HISTOGRAM_DIFF | flag_sets[rng.below(flag_sets.len())];
        cases.push(format!("{flags} {} {}", hex(&a), hex(&b)));
    }
    // Lines that occur often in the first file, so that every common run
    // counts more than 64 and histogram diff falls back to Myers' diff.
    for _ in 0..50 {
        let n = 70 + rng.below(100);
        let a: Vec<u8> = (0..n)
            .flat_map(|_| [b"x\n", b"y\n"][rng.below(2)].to_vec())
            .collect();
        let b: Vec<u8> = (0..n)
            .flat_map(|_| [b"x\n", b"y\n", b"z\n"][rng.below(3)].to_vec())
            .collect();
        cases.push(format!("{HISTOGRAM_DIFF} {} {}", hex(&a), hex(&b)));
    }
    for colliding in [64, 65] {
        let (a, b) = collision_pair(colliding);
        cases.push(format!("{HISTOGRAM_DIFF} {} {}", hex(&a), hex(&b)));
    }

    let bin = build("xdiff_histogram_probe", MAIN);
    let c = run(&bin, &cases);
    let rust: Vec<String> = cases.iter().map(|case| rust_case(case)).collect();
    assert_same(&cases, &c, &rust);
    let n = cases.len();
    assert_ne!(c[n - 2], " ERR", "64 colliding lines must not fail");
    assert_eq!(c[n - 1], " ERR", "65 colliding lines must fail in git");
}
