//! xdiff's Myers diff, change sliding and edit script, matching
//! `git/xdiff/xdiffi.c`.

mod common;

use common::Rng;
use common::xdiff::{assert_same, build_without, file_pair, hex, pool_line, run, unhex};
use inkwell::xdiff::diffi::{
    build_script, change_compact, do_diff, mark_ignorable_lines, mark_ignorable_regex,
};
use inkwell::xdiff::{
    Env, HISTOGRAM_DIFF, IGNORE_BLANK_LINES, IGNORE_WHITESPACE, IGNORE_WHITESPACE_CHANGE,
    INDENT_HEURISTIC, LineFilter, NEED_MINIMAL, Params,
};

/// The regular expression the C side ignores lines with.
const REGEX: &str = "^[ \\t]*[b{]";

/// What [`REGEX`] matches.
fn regex(line: &[u8]) -> bool {
    let rest: Vec<u8> = line
        .iter()
        .copied()
        .skip_while(|&c| c == b' ' || c == b'\t')
        .collect();
    matches!(rest.first(), Some(b'b' | b'{'))
}

const MAIN: &str = r#"
#include "xdiffi.c"

static void put_changed(xdfenv_t *xe)
{
	size_t i;

	printf(" |");
	for (i = 0; i < xe->xdf1.nrec; i++)
		printf("%d", xe->xdf1.changed[i]);
	printf(" ");
	for (i = 0; i < xe->xdf2.nrec; i++)
		printf("%d", xe->xdf2.changed[i]);
}

int main(void)
{
	char *line;
	regex_t re;
	regex_t *res[] = { &re };

	if (regcomp(&re, "REGEX", REG_EXTENDED | REG_NEWLINE))
		return 1;
	while ((line = next_line())) {
		xpparam_t xpp = { 0 };
		xdfenv_t xe;
		xdchange_t *xscr, *xch;
		mmfile_t mf1, mf2;
		size_t n1, n2;
		long compact_flags;

		xpp.flags = num(&line);
		compact_flags = num(&line);
		if (num(&line)) {
			xpp.ignore_regex = res;
			xpp.ignore_regex_nr = 1;
		}
		mf1.ptr = unhex(&line, &n1);
		mf1.size = n1;
		mf2.ptr = unhex(&line, &n2);
		mf2.size = n2;
		if (xdl_do_diff(&mf1, &mf2, &xpp, &xe) < 0)
			return 1;
		put_changed(&xe);
		if (xdl_change_compact(&xe.xdf1, &xe.xdf2, compact_flags) < 0 ||
		    xdl_change_compact(&xe.xdf2, &xe.xdf1, compact_flags) < 0 ||
		    xdl_build_script(&xe, &xscr) < 0)
			return 1;
		put_changed(&xe);
		if (xpp.flags & XDF_IGNORE_BLANK_LINES)
			xdl_mark_ignorable_lines(xscr, &xe, xpp.flags);
		if (xpp.ignore_regex)
			xdl_mark_ignorable_regex(xscr, &xe, &xpp);
		printf(" |");
		for (xch = xscr; xch; xch = xch->next)
			printf(" %ld,%ld,%ld,%ld,%d", xch->i1, xch->i2,
			       xch->chg1, xch->chg2, xch->ignore);
		printf("\n");
		xdl_free_script(xscr);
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
        " |{} {}",
        bits(env.file1.changed_lines()),
        bits(env.file2.changed_lines())
    ));
}

fn rust_case(case: &str) -> String {
    let t: Vec<&str> = case.split(' ').collect();
    let flags: u64 = t[0].parse().unwrap();
    let compact_flags: u64 = t[1].parse().unwrap();
    let filters: [LineFilter; 1] = [&regex];
    let params = Params {
        flags,
        ignore_regex: if t[2] == "1" { &filters } else { &[] },
        ..Params::default()
    };
    let (a, b) = (unhex(t[3]), unhex(t[4]));
    let mut out = String::new();
    let mut env = do_diff(&a, &b, &params).unwrap();
    put_changed(&mut out, &env);
    let Env { file1, file2 } = &mut env;
    change_compact(file1, file2, compact_flags);
    change_compact(file2, file1, compact_flags);
    put_changed(&mut out, &env);
    let mut script = build_script(&env);
    if flags & IGNORE_BLANK_LINES != 0 {
        mark_ignorable_lines(&mut script, &env, flags);
    }
    if !params.ignore_regex.is_empty() {
        mark_ignorable_regex(&mut script, &env, &params);
    }
    out.push_str(" |");
    for c in &script {
        out.push_str(&format!(
            " {},{},{},{},{}",
            c.i1,
            c.i2,
            c.chg1,
            c.chg2,
            i32::from(c.ignore)
        ));
    }
    out.trim_end().to_owned()
}

/// Two long files from a tiny pool, so few lines are discarded and the
/// diff is expensive enough for `xdl_split`'s heuristics, with shared
/// blocks to make long snakes.
fn expensive_pair(rng: &mut Rng, n: usize) -> (Vec<u8>, Vec<u8>) {
    let mut a = Vec::new();
    let mut b = Vec::new();
    while a.len() < n {
        if rng.below(3) == 0 {
            let block: Vec<Vec<u8>> = (0..20 + rng.below(40)).map(|_| pool_line(rng, 3)).collect();
            a.extend(block.iter().cloned());
            b.extend(block);
        } else {
            for _ in 0..rng.below(60) {
                a.push(pool_line(rng, 2));
            }
            for _ in 0..rng.below(60) {
                b.push(pool_line(rng, 2));
            }
        }
    }
    (a.concat(), b.concat())
}

#[test]
fn matches_git() {
    let diff_flags = [
        0,
        NEED_MINIMAL,
        IGNORE_WHITESPACE,
        IGNORE_WHITESPACE_CHANGE,
        IGNORE_BLANK_LINES,
        IGNORE_BLANK_LINES | IGNORE_WHITESPACE,
    ];
    let compact_flags = [
        0,
        INDENT_HEURISTIC,
        HISTOGRAM_DIFF,
        HISTOGRAM_DIFF | INDENT_HEURISTIC,
    ];
    let mut rng = Rng::new(0xd1ff_1234_5678);
    let mut cases = Vec::new();
    for i in 0..4000 {
        let (a, b) = file_pair(&mut rng, if i % 20 == 0 { 300 } else { 40 });
        let flags = diff_flags[rng.below(diff_flags.len())];
        let compact = compact_flags[rng.below(compact_flags.len())] | (flags & IGNORE_WHITESPACE);
        cases.push(format!(
            "{flags} {compact} {} {} {}",
            rng.below(2),
            hex(&a),
            hex(&b)
        ));
    }
    for i in 0..24 {
        let (a, b) = expensive_pair(&mut rng, 1000 + 500 * (i % 4));
        let flags = if i % 6 == 5 { NEED_MINIMAL } else { 0 };
        cases.push(format!(
            "{flags} {INDENT_HEURISTIC} 0 {} {}",
            hex(&a),
            hex(&b)
        ));
    }
    // xdl_split only tries its heuristics once the cost passes 256, which
    // the cost limit, bogosqrt(ndiags), allows from 65 536 lines in all.
    for i in 0..3 {
        let (a, b) = expensive_pair(&mut rng, 34_000);
        cases.push(format!(
            "0 {} 0 {} {}",
            [0, INDENT_HEURISTIC][i % 2],
            hex(&a),
            hex(&b)
        ));
    }
    for (a, b) in [
        (&b""[..], &b""[..]),
        (b"x\n", b""),
        (b"", b"x"),
        (b"x", b"x\n"),
    ] {
        cases.push(format!("0 0 0 {} {}", hex(a), hex(b)));
    }

    let bin = build_without(
        "xdiff_diffi_probe",
        &MAIN.replace("REGEX", REGEX),
        &["xdiffi.c"],
    );
    let c = run(&bin, &cases);
    let rust: Vec<String> = cases.iter().map(|case| rust_case(case)).collect();
    assert_same(&cases, &c, &rust);
}
