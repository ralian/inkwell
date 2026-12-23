//! xdiff's line classification and trimming, matching
//! `git/xdiff/xprepare.c`.

mod common;

use common::Rng;
use common::xdiff::{assert_same, build, file_pair, hex, run, unhex};
use inkwell::xdiff::prepare::prepare_env;
use inkwell::xdiff::{
    File, HISTOGRAM_DIFF, IGNORE_CR_AT_EOL, IGNORE_WHITESPACE, IGNORE_WHITESPACE_AT_EOL,
    IGNORE_WHITESPACE_CHANGE, NEED_MINIMAL, PATIENCE_DIFF,
};

const MAIN: &str = r#"
static void put_file(xdfile_t *xdf)
{
	size_t i;

	printf(" %zu %td %td |", xdf->nrec, xdf->dstart, xdf->dend);
	for (i = 0; i < xdf->nrec; i++)
		printf(" %zu:%zu", xdf->recs[i].minimal_perfect_hash,
		       xdf->recs[i].size);
	printf(" |");
	for (i = 0; i < xdf->nrec; i++)
		printf("%d", xdf->changed[i]);
	printf(" |");
	for (i = 0; i < xdf->nreff; i++)
		printf(" %zu", xdf->reference_index[i]);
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
		if (xdl_prepare_env(&mf1, &mf2, &xpp, &xe) < 0)
			return 1;
		put_file(&xe.xdf1);
		put_file(&xe.xdf2);
		printf("\n");
		xdl_free_env(&xe);
	}
	return 0;
}
"#;

fn put_file(out: &mut String, xdf: &File) {
    out.push_str(&format!(" {} {} {} |", xdf.nrec(), xdf.dstart, xdf.dend));
    for rec in &xdf.recs {
        out.push_str(&format!(" {}:{}", rec.class, rec.line.len()));
    }
    out.push_str(" |");
    for &c in xdf.changed_lines() {
        out.push(if c { '1' } else { '0' });
    }
    out.push_str(" |");
    for i in &xdf.reference_index {
        out.push_str(&format!(" {i}"));
    }
}

#[test]
fn matches_git() {
    let flag_sets = [
        0,
        NEED_MINIMAL,
        PATIENCE_DIFF,
        HISTOGRAM_DIFF,
        IGNORE_WHITESPACE,
        IGNORE_WHITESPACE_CHANGE,
        IGNORE_WHITESPACE_AT_EOL,
        IGNORE_CR_AT_EOL,
        IGNORE_WHITESPACE_CHANGE | NEED_MINIMAL,
        IGNORE_CR_AT_EOL | HISTOGRAM_DIFF,
    ];
    let mut rng = Rng::new(0x5_eed0_f1e5);
    let mut cases = Vec::new();
    for i in 0..3000 {
        let (a, b) = file_pair(&mut rng, if i % 10 == 0 { 400 } else { 40 });
        let flags = flag_sets[i % flag_sets.len()];
        cases.push(format!("{flags} {} {}", hex(&a), hex(&b)));
    }
    for (a, b) in [
        (&b""[..], &b""[..]),
        (b"x\n", b""),
        (b"", b"x"),
        (b"x", b"x\n"),
    ] {
        cases.push(format!("0 {} {}", hex(a), hex(b)));
    }

    let bin = build("xdiff_prepare_probe", MAIN);
    let c = run(&bin, &cases);
    let mut multimatch_discards = 0;
    let rust: Vec<String> = cases
        .iter()
        .map(|case| {
            let t: Vec<&str> = case.split(' ').collect();
            let (a, b) = (unhex(t[1]), unhex(t[2]));
            let env = prepare_env(&a, &b, t[0].parse().unwrap());
            for (xdf, other) in [(&env.file1, &env.file2), (&env.file2, &env.file1)] {
                multimatch_discards += xdf
                    .recs
                    .iter()
                    .zip(xdf.changed_lines())
                    .filter(|&(rec, &changed)| {
                        changed && other.recs.iter().any(|r| r.class == rec.class)
                    })
                    .count();
            }
            let mut out = String::new();
            put_file(&mut out, &env.file1);
            put_file(&mut out, &env.file2);
            out.trim_end().to_owned()
        })
        .collect();
    assert_same(&cases, &c, &rust);
    assert!(
        multimatch_discards > 100,
        "too few lines discarded for having many matches: {multimatch_discards}"
    );
}
