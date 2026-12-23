//! xdiff's patience diff, matching `git/xdiff/xpatience.c`.

mod common;

use common::Rng;
use common::xdiff::{assert_same, build, file_pair, hex, pool_line, run, unhex};
use inkwell::xdiff::diffi::do_diff;
use inkwell::xdiff::{IGNORE_WHITESPACE, IGNORE_WHITESPACE_CHANGE, PATIENCE_DIFF, Params};

const MAIN: &str = r#"
int main(void)
{
	char *line;

	while ((line = next_line())) {
		xpparam_t xpp = { 0 };
		xdfenv_t xe;
		mmfile_t mf1, mf2;
		size_t n1, n2, i, nr;
		char **anchors;

		xpp.flags = num(&line);
		nr = num(&line);
		anchors = xmalloc(nr * sizeof(*anchors) + 1);
		for (i = 0; i < nr; i++)
			anchors[i] = unhex(&line, &n1);
		xpp.anchors = anchors;
		xpp.anchors_nr = nr;
		mf1.ptr = unhex(&line, &n1);
		mf1.size = n1;
		mf2.ptr = unhex(&line, &n2);
		mf2.size = n2;
		if (xdl_do_diff(&mf1, &mf2, &xpp, &xe) < 0)
			return 1;
		printf(" ");
		for (i = 0; i < xe.xdf1.nrec; i++)
			printf("%d", xe.xdf1.changed[i]);
		printf(" ");
		for (i = 0; i < xe.xdf2.nrec; i++)
			printf("%d", xe.xdf2.changed[i]);
		printf("\n");
		xdl_free_env(&xe);
	}
	return 0;
}
"#;

/// Two files of numbered lines that each occur once, moved about,
/// dropped, added and sometimes repeated, among lines from a pool.
fn unique_pair(rng: &mut Rng, n: usize) -> (Vec<u8>, Vec<u8>) {
    let mut ids: Vec<usize> = (0..n).collect();
    let mut a = Vec::new();
    for &id in &ids {
        a.push(format!("u{id}\n").into_bytes());
        for _ in 0..rng.below(3) {
            a.push(pool_line(rng, 4));
        }
    }
    for _ in 0..rng.below(n / 3 + 1) {
        let i = rng.below(n.max(1));
        let j = (i + rng.below(8)).min(n.saturating_sub(1));
        ids.swap(i.min(n.saturating_sub(1)), j);
    }
    let mut b = Vec::new();
    for &id in &ids {
        match rng.below(10) {
            0 => {}
            1 => b.push(format!("u{}\n", n + rng.below(n + 1)).into_bytes()),
            2 => {
                b.push(format!("u{id}\n").into_bytes());
                b.push(format!("u{}\n", rng.below(n + 1)).into_bytes());
            }
            _ => b.push(format!("u{id}\n").into_bytes()),
        }
        for _ in 0..rng.below(3) {
            b.push(pool_line(rng, 4));
        }
    }
    (a.concat(), b.concat())
}

#[test]
fn matches_git() {
    const ANCHORS: &[&[u8]] = &[b"u1", b"u7\n", b"u", b"", b"u3\nu4", b"foo", b"\t"];
    let flag_sets = [0, IGNORE_WHITESPACE, IGNORE_WHITESPACE_CHANGE];
    let mut rng = Rng::new(0x9a71_e0ce);
    let mut cases = Vec::new();
    for i in 0..4000 {
        let (a, b) = match i % 3 {
            0 => file_pair(&mut rng, 60),
            _ => unique_pair(&mut rng, if i % 50 == 1 { 400 } else { 30 }),
        };
        let flags = PATIENCE_DIFF | flag_sets[rng.below(flag_sets.len())];
        let anchors: Vec<String> = match rng.below(3) {
            0 => Vec::new(),
            _ => (0..1 + rng.below(2))
                .map(|_| hex(ANCHORS[rng.below(ANCHORS.len())]))
                .collect(),
        };
        let mut case = format!("{flags} {}", anchors.len());
        for anchor in &anchors {
            case.push_str(&format!(" {anchor}"));
        }
        cases.push(format!("{case} {} {}", hex(&a), hex(&b)));
    }

    let bin = build("xdiff_patience_probe", MAIN);
    let c = run(&bin, &cases);
    let rust: Vec<String> = cases
        .iter()
        .map(|case| {
            let t: Vec<&str> = case.split(' ').collect();
            let nr: usize = t[1].parse().unwrap();
            let anchors: Vec<Vec<u8>> = t[2..2 + nr].iter().map(|a| unhex(a)).collect();
            let anchors: Vec<&[u8]> = anchors.iter().map(|a| &a[..]).collect();
            let (a, b) = (unhex(t[2 + nr]), unhex(t[3 + nr]));
            let params = Params {
                flags: t[0].parse().unwrap(),
                anchors: &anchors,
                ..Params::default()
            };
            let env = do_diff(&a, &b, &params);
            let bits = |c: &[bool]| {
                c.iter()
                    .map(|&b| if b { '1' } else { '0' })
                    .collect::<String>()
            };
            format!(
                " {} {}",
                bits(env.file1.changed_lines()),
                bits(env.file2.changed_lines())
            )
            .trim_end()
            .to_owned()
        })
        .collect();
    assert_same(&cases, &c, &rust);
}
