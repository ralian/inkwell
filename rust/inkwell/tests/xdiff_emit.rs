//! xdiff's hunk output, through `xdl_diff`, matching `git/xdiff/xemit.c`.

mod common;

use common::Rng;
use common::xdiff::{Recorder, assert_same, build, file_pair, hex, run, unhex, unique_pair};
use inkwell::xdiff::diffi::{diff, diff_hunks};
use inkwell::xdiff::emit::{EmitConf, FUNCCONTEXT, FUNCNAMES, FindFunc, NO_HUNK_HDR};
use inkwell::xdiff::{
    HISTOGRAM_DIFF, IGNORE_BLANK_LINES, IGNORE_WHITESPACE, INDENT_HEURISTIC, LineFilter,
    PATIENCE_DIFF, Params,
};

const REGEX: &str = "^[ \\t]*[b{]";

fn regex(line: &[u8]) -> bool {
    let rest: Vec<u8> = line
        .iter()
        .copied()
        .skip_while(|&c| c == b' ' || c == b'\t')
        .collect();
    matches!(rest.first(), Some(b'b' | b'{'))
}

/// The custom function finder: lines starting with `u` or `int`, named by
/// a marker and the line without its newline, cut to the buffer.
fn find_func(line: &[u8], buf: &mut [u8]) -> Option<usize> {
    if !(line.starts_with(b"u") || line.starts_with(b"int")) {
        return None;
    }
    let name = [&b"F:"[..], line.strip_suffix(b"\n").unwrap_or(line)].concat();
    let len = name.len().min(buf.len());
    buf[..len].copy_from_slice(&name[..len]);
    Some(len)
}

const MAIN: &str = r#"
static long find_func(const char *line, long len, char *buf, long size,
		      void *priv UNUSED)
{
	long n;

	if (!(len >= 1 && line[0] == 'u') &&
	    !(len >= 3 && !strncmp(line, "int", 3)))
		return -1;
	if (len && line[len - 1] == '\n')
		len--;
	n = 0;
	if (n < size)
		buf[n++] = 'F';
	if (n < size)
		buf[n++] = ':';
	if (len > size - n)
		len = size - n;
	memcpy(buf + n, line, len);
	return n + len;
}

static int hunk_func(long a, long b, long c, long d, void *priv UNUSED)
{
	printf(" R %ld %ld %ld %ld", a, b, c, d);
	return 0;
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
		xdemitconf_t xecfg = { 0 };
		xdemitcb_t ecb = { NULL, NULL, record_line };
		mmfile_t mf1, mf2;
		size_t n1, n2;
		long mode;

		xpp.flags = num(&line);
		xecfg.ctxlen = num(&line);
		xecfg.interhunkctxlen = num(&line);
		xecfg.flags = num(&line);
		mode = num(&line);
		if (num(&line))
			xecfg.find_func = find_func;
		if (num(&line)) {
			xpp.ignore_regex = res;
			xpp.ignore_regex_nr = 1;
		}
		if (mode == 1)
			ecb.out_hunk = record_hunk;
		if (mode == 2)
			xecfg.hunk_func = hunk_func;
		mf1.ptr = unhex(&line, &n1);
		mf1.size = n1;
		mf2.ptr = unhex(&line, &n2);
		mf2.size = n2;
		if (xdl_diff(&mf1, &mf2, &xpp, &xecfg, &ecb) < 0)
			printf(" ERR");
		printf("\n");
	}
	return 0;
}
"#;

fn rust_case(case: &str) -> String {
    let t: Vec<&str> = case.split(' ').collect();
    let n = |i: usize| t[i].parse::<i64>().unwrap();
    let filters: [LineFilter; 1] = [&regex];
    let params = Params {
        flags: n(0) as u64,
        ignore_regex: if n(6) == 1 { &filters } else { &[] },
        ..Params::default()
    };
    let finder: FindFunc = &find_func;
    let conf = EmitConf {
        ctxlen: n(1) as isize,
        interhunkctxlen: n(2) as isize,
        flags: n(3) as u64,
        find_func: (n(5) == 1).then_some(finder),
    };
    let (a, b) = (unhex(t[7]), unhex(t[8]));
    let mut out = String::new();
    let result = if n(4) == 2 {
        diff_hunks(&a, &b, &params, &conf, |a, b, c, d| {
            out.push_str(&format!(" R {a} {b} {c} {d}"));
            Ok::<(), ()>(())
        })
        .map(|_| ())
    } else {
        let mut rec = Recorder {
            hunks: n(4) == 1,
            ..Recorder::default()
        };
        let result = diff(&a, &b, &params, &conf, &mut rec);
        out = rec.out;
        result
    };
    if result.is_err() {
        out.push_str(" ERR");
    }
    out
}

/// Two files of C-like lines, with function lines, blank lines, long
/// lines to cut, and numbered lines; the second edited from the first.
fn code_pair(rng: &mut Rng, n: usize) -> (Vec<u8>, Vec<u8>) {
    const LINES: &[&str] = &[
        "int main(void)\n",
        "{\n",
        "\treturn 0;\n",
        "}\n",
        "\n",
        "   \n",
        "static_function_with_a_rather_long_name_to_see_how_hunk_headers_get_cut(void)   \n",
        "$var\n",
        "_private\n",
        "\tx++;\n",
        "\tif (x)\n",
        "\t\tbreak;\n",
        "int a_long_function_name_that_runs_past_the_eighty_byte_buffer_of_func_line(int argc)\n",
    ];
    let line = |rng: &mut Rng| -> Vec<u8> {
        if rng.below(4) == 0 {
            format!("u{}\n", rng.below(50)).into_bytes()
        } else {
            LINES[rng.below(LINES.len())].as_bytes().to_vec()
        }
    };
    let a: Vec<Vec<u8>> = (0..n).map(|_| line(rng)).collect();
    let mut b = Vec::new();
    for l in &a {
        match rng.below(12) {
            0 => {}
            1 => b.push(line(rng)),
            2 => {
                b.push(l.clone());
                for _ in 0..rng.below(4) {
                    b.push(line(rng));
                }
            }
            _ => b.push(l.clone()),
        }
    }
    let mut a = a.concat();
    let b = b.concat();
    if rng.below(6) == 0 {
        a.pop();
    }
    (a, b)
}

#[test]
fn matches_git() {
    let algorithms = [0, PATIENCE_DIFF, HISTOGRAM_DIFF, INDENT_HEURISTIC];
    let extra = [
        0,
        IGNORE_BLANK_LINES,
        IGNORE_WHITESPACE,
        IGNORE_BLANK_LINES | IGNORE_WHITESPACE,
    ];
    let emit_flags = [
        0,
        FUNCNAMES,
        FUNCCONTEXT,
        FUNCNAMES | FUNCCONTEXT,
        NO_HUNK_HDR,
        FUNCNAMES | NO_HUNK_HDR,
    ];
    let mut rng = Rng::new(0xe417_0123);
    let mut cases = Vec::new();
    for i in 0..6000 {
        let (a, b) = match i % 3 {
            0 => file_pair(&mut rng, 60),
            1 => unique_pair(&mut rng, 25),
            _ => code_pair(&mut rng, if i % 60 == 2 { 400 } else { 50 }),
        };
        let flags = algorithms[rng.below(4)] | extra[rng.below(4)];
        let ctxlen = [0, 1, 3, 3, 5][rng.below(5)];
        let inter = [0, 0, 1, 4][rng.below(4)];
        let eflags = emit_flags[rng.below(emit_flags.len())];
        let mode = [0, 0, 1, 2][rng.below(4)];
        cases.push(format!(
            "{flags} {ctxlen} {inter} {eflags} {mode} {} {} {} {}",
            rng.below(2),
            rng.below(3) / 2,
            hex(&a),
            hex(&b)
        ));
    }

    let bin = build("xdiff_emit_probe", &MAIN.replace("REGEX", REGEX));
    let c = run(&bin, &cases);
    let rust: Vec<String> = cases
        .iter()
        .map(|case| rust_case(case).trim_end().to_owned())
        .collect();
    assert_same(&cases, &c, &rust);
}
