//! xdiff's three-way merge, matching `git/xdiff/xmerge.c`.

mod common;

use common::Rng;
use common::xdiff::{assert_same, build, hex, pool_line, run, unhex};
use inkwell::xdiff::merge::{Favor, Level, MergeParams, Style, merge};
use inkwell::xdiff::{HISTOGRAM_DIFF, IGNORE_WHITESPACE_CHANGE, PATIENCE_DIFF, Params};

const MAIN: &str = r#"
static const char *name(char **line)
{
	size_t n;
	char *t = *line;

	while (*t == ' ')
		t++;
	if (*t == 'N') {
		token(line);
		return NULL;
	}
	return unhex(line, &n);
}

int main(void)
{
	char *line;

	while ((line = next_line())) {
		xmparam_t xmp = { 0 };
		mmfile_t orig, mf1, mf2, result;
		size_t n;
		int status;

		xmp.xpp.flags = num(&line);
		xmp.level = num(&line);
		xmp.favor = num(&line);
		xmp.style = num(&line);
		xmp.marker_size = num(&line);
		xmp.file1 = name(&line);
		xmp.file2 = name(&line);
		xmp.ancestor = name(&line);
		orig.ptr = unhex(&line, &n);
		orig.size = n;
		mf1.ptr = unhex(&line, &n);
		mf1.size = n;
		mf2.ptr = unhex(&line, &n);
		mf2.size = n;
		status = xdl_merge(&orig, &mf1, &mf2, &xmp, &result);
		if (status < 0) {
			printf("ERR\n");
			continue;
		}
		printf("%d ", status);
		put_hex(result.ptr, result.size);
		printf("\n");
		free(result.ptr);
	}
	return 0;
}
"#;

/// An ancestor and two sides: each side drops, replaces and adds lines,
/// and sometimes both make the same edit. Files may use CR LF and may lack
/// a final newline.
fn merge_case(rng: &mut Rng) -> [Vec<u8>; 3] {
    let n = rng.below(40);
    let pool = 2 + rng.below(6);
    let line = |rng: &mut Rng| -> Vec<u8> {
        match rng.below(5) {
            0 => format!("u{}\n", rng.below(30)).into_bytes(),
            1 => b"--\n".to_vec(),
            _ => pool_line(rng, pool),
        }
    };
    let base: Vec<Vec<u8>> = (0..n).map(|_| line(rng)).collect();
    let mut side1 = Vec::new();
    let mut side2 = Vec::new();
    for l in &base {
        let edit = |out: &mut Vec<Vec<u8>>, kind: usize, new: &[u8]| match kind {
            0 => {}
            1 => out.push(new.to_vec()),
            2 => {
                out.push(l.clone());
                out.push(new.to_vec());
            }
            _ => out.push(l.clone()),
        };
        if rng.below(8) == 0 {
            let (kind, new) = (rng.below(3), line(rng));
            edit(&mut side1, kind, &new);
            edit(&mut side2, kind, &new);
        } else {
            let (k1, new1) = (rng.below(9), line(rng));
            let (k2, new2) = (rng.below(9), line(rng));
            edit(&mut side1, k1, &new1);
            edit(&mut side2, k2, &new2);
        }
    }
    let crlf = rng.below(4);
    let mut files = [base.concat(), side1.concat(), side2.concat()];
    for (i, f) in files.iter_mut().enumerate() {
        if crlf == 1 || (crlf == 2 && i == rng.below(3)) {
            *f = f
                .iter()
                .flat_map(|&c| {
                    if c == b'\n' {
                        vec![b'\r', b'\n']
                    } else {
                        vec![c]
                    }
                })
                .collect();
        }
        if !f.is_empty() && rng.below(6) == 0 {
            f.pop();
        }
    }
    files
}

fn rust_case(case: &str) -> String {
    let t: Vec<&str> = case.split(' ').collect();
    let n = |i: usize| t[i].parse::<usize>().unwrap();
    let names: Vec<Option<Vec<u8>>> = (5..8).map(|i| (t[i] != "N").then(|| unhex(t[i]))).collect();
    let (orig, a, b) = (unhex(t[8]), unhex(t[9]), unhex(t[10]));
    let xmp = MergeParams {
        params: Params {
            flags: n(0) as u64,
            ..Params::default()
        },
        level: [
            Level::Minimal,
            Level::Eager,
            Level::Zealous,
            Level::ZealousAlnum,
        ][n(1)],
        favor: [
            None,
            Some(Favor::Ours),
            Some(Favor::Theirs),
            Some(Favor::Union),
        ][n(2)],
        style: [Style::Merge, Style::Diff3, Style::ZealousDiff3][n(3)],
        marker_size: n(4),
        file1: names[0].as_deref(),
        file2: names[1].as_deref(),
        ancestor: names[2].as_deref(),
    };
    match merge(&orig, &a, &b, &xmp) {
        Ok(m) => format!("{} {}", m.conflicts, hex(&m.result)),
        Err(_) => "ERR".to_owned(),
    }
}

#[test]
fn matches_git() {
    let flag_sets = [
        0,
        0,
        PATIENCE_DIFF,
        HISTOGRAM_DIFF,
        IGNORE_WHITESPACE_CHANGE,
    ];
    let names = ["N", "-", "6f757273", "7468656972732f66696c652e63"];
    let mut rng = Rng::new(0x3e46_e000);
    let mut cases = Vec::new();
    for _ in 0..8000 {
        let [orig, a, b] = merge_case(&mut rng);
        let flags = flag_sets[rng.below(flag_sets.len())];
        let level = rng.below(4);
        let favor = [0, 0, 0, 1, 2, 3][rng.below(6)];
        let style = rng.below(3);
        let marker = [0, 0, 3, 10][rng.below(4)];
        let (n1, n2, n3) = (
            names[rng.below(4)],
            names[rng.below(4)],
            names[rng.below(4)],
        );
        cases.push(format!(
            "{flags} {level} {favor} {style} {marker} {n1} {n2} {n3} {} {} {}",
            hex(&orig),
            hex(&a),
            hex(&b)
        ));
    }

    let bin = build("xdiff_merge_probe", MAIN);
    let c = run(&bin, &cases);
    let rust: Vec<String> = cases.iter().map(|case| rust_case(case)).collect();
    assert_same(&cases, &c, &rust);
    let conflicted = c
        .iter()
        .filter(|r| !r.starts_with("0 ") && *r != "ERR")
        .count();
    assert!(
        conflicted > 1000,
        "too few merges with conflicts: {conflicted}"
    );
}
