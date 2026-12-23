//! xdiff's line helpers, matching `git/xdiff/xutils.c`.

mod common;

use common::Rng;
use common::xdiff::{Recorder, assert_same, build, hex, run};
use inkwell::xdiff::utils::{
    blankline, bogosqrt, emit_diffrec, emit_hunk_hdr, guess_lines, hash_record,
    hash_record_verbatim, hash_record_with_whitespace, hashbits, push_num, recmatch,
};
use inkwell::xdiff::{
    IGNORE_CR_AT_EOL, IGNORE_WHITESPACE, IGNORE_WHITESPACE_AT_EOL, IGNORE_WHITESPACE_CHANGE,
};

const MAIN: &str = r#"
int main(void)
{
	char *line;

	while ((line = next_line())) {
		char *cmd = token(&line);
		size_t n1, n2;

		if (!strcmp(cmd, "hash")) {
			long flags = num(&line);
			char *a = unhex(&line, &n1);
			const uint8_t *p = (const uint8_t *)a;
			const uint8_t *q = p;
			uint64_t h = xdl_hash_record(&p, q + n1, flags);
			uint64_t v = xdl_hash_record_verbatim(&q, (const uint8_t *)a + n1);
			const uint8_t *w = (const uint8_t *)a;
			uint64_t ws = xdl_hash_record_with_whitespace(&w, w + n1, flags);
			printf("%llu %ld %llu %ld %llu %ld", (unsigned long long)h,
			       (long)(p - (const uint8_t *)a), (unsigned long long)v,
			       (long)(q - (const uint8_t *)a), (unsigned long long)ws,
			       (long)(w - (const uint8_t *)a));
		} else if (!strcmp(cmd, "match")) {
			long flags = num(&line);
			char *a = unhex(&line, &n1), *b = unhex(&line, &n2);
			printf("%d %d", xdl_recmatch(a, n1, b, n2, flags),
			       xdl_blankline(a, n1, flags));
		} else if (!strcmp(cmd, "bits")) {
			unsigned long n = strtoul(token(&line), NULL, 10);
			printf("%u %llu", xdl_hashbits((unsigned int)n),
			       (unsigned long long)xdl_bogosqrt(n));
		} else if (!strcmp(cmd, "guess")) {
			long sample = num(&line);
			mmfile_t mf;
			mf.ptr = unhex(&line, &n1);
			mf.size = n1;
			printf("%ld", xdl_guess_lines(&mf, sample));
		} else if (!strcmp(cmd, "num")) {
			char buf[32];
			long v = strtol(token(&line), NULL, 10);
			int len = xdl_num_out(buf, v);
			put_hex(buf, len);
		} else if (!strcmp(cmd, "hdr")) {
			xdemitcb_t ecb = { NULL, NULL, record_line };
			long s1 = num(&line), c1 = num(&line);
			long s2 = num(&line), c2 = num(&line);
			char *func = unhex(&line, &n1);
			int hunks = (int)num(&line);

			if (hunks)
				ecb.out_hunk = record_hunk;
			xdl_emit_hunk_hdr(s1, c1, s2, c2, func, n1, &ecb);
		} else if (!strcmp(cmd, "rec")) {
			xdemitcb_t ecb = { NULL, NULL, record_line };
			char *pre = unhex(&line, &n1), *rec = unhex(&line, &n2);
			xdl_emit_diffrec(rec, n2, pre, n1, &ecb);
		}
		printf("\n");
	}
	return 0;
}
"#;

/// Every combination of the whitespace flags.
fn flag_sets() -> Vec<u64> {
    let bits = [
        IGNORE_WHITESPACE,
        IGNORE_WHITESPACE_CHANGE,
        IGNORE_WHITESPACE_AT_EOL,
        IGNORE_CR_AT_EOL,
    ];
    (0..16u32)
        .map(|m| (0..4).filter(|i| m & (1 << i) != 0).map(|i| bits[i]).sum())
        .collect()
}

/// A short line from bytes where whitespace handling differs, sometimes
/// without a newline, sometimes with more lines after it.
fn line(rng: &mut Rng) -> Vec<u8> {
    const BYTES: &[u8] = b"  \t\t\r\rab\x0b\x0c";
    let mut l: Vec<u8> = (0..rng.below(9))
        .map(|_| BYTES[rng.below(BYTES.len())])
        .collect();
    match rng.below(4) {
        0 => {}
        1 => l.extend_from_slice(b"\r\n"),
        _ => l.push(b'\n'),
    }
    if rng.below(5) == 0 {
        l.extend_from_slice(b"next\n");
    }
    l
}

/// The first line of `data`, with its newline.
fn first_line(data: &[u8]) -> &[u8] {
    &data[..hash_record_verbatim(data).1]
}

fn rust_case(case: &str) -> String {
    let unhex = |t: &str| -> Vec<u8> {
        if t == "-" {
            return Vec::new();
        }
        (0..t.len() / 2)
            .map(|i| u8::from_str_radix(&t[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    };
    let t: Vec<&str> = case.split(' ').collect();
    match t[0] {
        "hash" => {
            let flags: u64 = t[1].parse().unwrap();
            let data = unhex(t[2]);
            let (h, n) = hash_record(&data, flags);
            let (v, vn) = hash_record_verbatim(&data);
            let (w, wn) = hash_record_with_whitespace(&data, flags);
            format!("{h} {n} {v} {vn} {w} {wn}")
        }
        "match" => {
            let flags: u64 = t[1].parse().unwrap();
            let (a, b) = (unhex(t[2]), unhex(t[3]));
            format!(
                "{} {}",
                i32::from(recmatch(&a, &b, flags)),
                i32::from(blankline(&a, flags))
            )
        }
        "bits" => {
            let n: u64 = t[1].parse().unwrap();
            format!("{} {}", hashbits(n as u32), bogosqrt(n))
        }
        "guess" => guess_lines(&unhex(t[2]), t[1].parse().unwrap()).to_string(),
        "num" => {
            let mut out = Vec::new();
            push_num(&mut out, t[1].parse().unwrap());
            hex(&out)
        }
        "hdr" => {
            let n = |i: usize| t[i].parse::<i64>().unwrap();
            let mut rec = Recorder {
                hunks: t[6] == "1",
                ..Recorder::default()
            };
            emit_hunk_hdr(n(1), n(2), n(3), n(4), &unhex(t[5]), &mut rec).unwrap();
            rec.out
        }
        "rec" => {
            let mut rec = Recorder::default();
            emit_diffrec(&unhex(t[2]), &unhex(t[1]), &mut rec).unwrap();
            rec.out
        }
        _ => unreachable!(),
    }
}

#[test]
fn matches_git() {
    let mut rng = Rng::new(0x1234_5678_9abc_def1);
    let mut cases = Vec::new();
    let flags = flag_sets();
    for _ in 0..3000 {
        let (a, b) = (line(&mut rng), line(&mut rng));
        for &f in &flags {
            cases.push(format!("hash {f} {}", hex(&a)));
            cases.push(format!(
                "match {f} {} {}",
                hex(first_line(&a)),
                hex(first_line(&b))
            ));
        }
    }
    let text = rng.text(200);
    for f in &flags {
        cases.push(format!("hash {f} {}", hex(&text)));
    }
    for n in (0..70).chain([
        1000,
        65535,
        65536,
        65537,
        1 << 31,
        (1 << 31) + 1,
        u32::MAX as u64,
    ]) {
        cases.push(format!("bits {n}"));
    }
    for sample in [1, 3, 20, 256] {
        for data in [&b""[..], b"\n", b"x", b"a\nbb\nccc", &text] {
            cases.push(format!("guess {sample} {}", hex(data)));
        }
    }
    for v in [0, 1, -1, 9, 10, 12345, -987654321, i64::MAX, i64::MIN + 1] {
        cases.push(format!("num {v}"));
    }
    let long_func = vec![b'f'; 200];
    for (s1, c1, s2, c2) in [
        (1, 1, 1, 1),
        (1, 0, 1, 3),
        (5, 2, 0, 0),
        (10, 1, 12, 0),
        (123456, 7, 99999, 1),
    ] {
        for func in [&b""[..], b"int main(void)", &long_func] {
            for hunks in [0, 1] {
                cases.push(format!("hdr {s1} {c1} {s2} {c2} {} {hunks}", hex(func)));
            }
        }
    }
    for (pre, rec) in [
        (&b"+"[..], &b"line\n"[..]),
        (b" ", b"no newline"),
        (b"-", b""),
        (b"", b"x\n"),
    ] {
        cases.push(format!("rec {} {}", hex(pre), hex(rec)));
    }

    let bin = build("xdiff_utils_probe", MAIN);
    let c = run(&bin, &cases);
    let rust: Vec<String> = cases.iter().map(|case| rust_case(case)).collect();
    assert_same(&cases, &c, &rust);
}
