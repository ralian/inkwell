//! Git wildmatch, matching `git/wildmatch.c` and the cases in
//! `git/t/t3070-wildmatch.sh`.

mod common;

use std::fs;

use common::{Rng, git_dir};
use inkwell::wildmatch::{CASEFOLD, PATHNAME, wildmatch};
use layout_check::{Probe, c_string};

const FLAG_SETS: [u32; 4] = [PATHNAME, PATHNAME | CASEFOLD, 0, CASEFOLD];

/// Git's `test-tool wildmatch` drops a leading `XXX/` so a pattern can
/// start with `/`.
fn test_tool_arg(s: &[u8]) -> &[u8] {
    s.strip_prefix(b"XXX/").map_or(s, |_| &s[3..])
}

fn c_match(pattern: &[u8], text: &[u8], flags: u32) -> i128 {
    i128::from(wildmatch(pattern, text, flags).is_none())
}

#[test]
fn t3070_cases_match_git_expectations() {
    let script = fs::read_to_string(git_dir().join("t/t3070-wildmatch.sh")).expect("read t3070");
    let cases = t3070_cases(&script);
    assert!(cases.len() > 100, "parsed {} cases", cases.len());
    for case in &cases {
        let text = test_tool_arg(&case.text);
        let pattern = test_tool_arg(&case.pattern);
        for (flags, expect) in FLAG_SETS.iter().zip(case.expect) {
            let matched = wildmatch(pattern, text, *flags).is_some();
            assert_eq!(
                matched, expect,
                "flags {flags}: text {:?} pattern {:?}",
                case.text, case.pattern
            );
        }
    }
}

#[test]
fn matches_c() {
    let git = git_dir();
    let mut probe = Probe::new("wildmatch_probe");
    probe
        .include_dir(&git)
        .cflag(git.join("wildmatch.c").to_str().expect("UTF-8 path"))
        .cflag(git.join("ctype.c").to_str().expect("UTF-8 path"))
        .cflag(git.join("hex-ll.c").to_str().expect("UTF-8 path"))
        .header("git-compat-util.h")
        .header("wildmatch.h");

    let script = fs::read_to_string(git.join("t/t3070-wildmatch.sh")).expect("read t3070");
    for case in t3070_cases(&script) {
        check(&mut probe, &case.pattern, &case.text);
        check(
            &mut probe,
            test_tool_arg(&case.pattern),
            test_tool_arg(&case.text),
        );
    }

    for class in [
        "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space",
        "upper", "xdigit",
    ] {
        let pattern = format!("[[:{class}:]]").into_bytes();
        for byte in 1..=255u8 {
            check(&mut probe, &pattern, &[byte]);
        }
    }

    let mut rng = Rng::new(0x00c0_ffee_u64);
    for _ in 0..200 {
        let pattern = random_pattern(&mut rng);
        let text = random_text(&mut rng);
        check(&mut probe, &pattern, &text);
    }

    check(
        &mut probe,
        b"*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a",
        b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab",
    );

    probe.run();
}

fn check(probe: &mut Probe, pattern: &[u8], text: &[u8]) {
    if pattern.contains(&0) || text.contains(&0) {
        return;
    }
    let pattern_c = c_string(pattern);
    let text_c = c_string(text);
    for flags in FLAG_SETS {
        probe.constant(
            &format!("wildmatch({pattern_c}, {text_c}, {flags})"),
            c_match(pattern, text, flags),
        );
    }
}

struct Case {
    expect: [bool; 4],
    text: Vec<u8>,
    pattern: Vec<u8>,
}

fn t3070_cases(script: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut lines = script.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix("match ") else {
            continue;
        };
        let mut joined = rest.to_owned();
        while joined.ends_with('\\') {
            joined.pop();
            joined.push(' ');
            joined.push_str(lines.next().expect("continued match").trim());
        }
        let tokens = shell_tokens(&joined);
        let (expect, text, pattern) = if tokens.len() == 6 {
            (&tokens[..4], &tokens[4], &tokens[5])
        } else if tokens.len() == 10 {
            (&tokens[..4], &tokens[8], &tokens[9])
        } else {
            panic!("bad match line: {joined}");
        };
        cases.push(Case {
            expect: [
                expect[0] == "1",
                expect[1] == "1",
                expect[2] == "1",
                expect[3] == "1",
            ],
            text: text.as_bytes().to_vec(),
            pattern: pattern.as_bytes().to_vec(),
        });
    }
    cases
}

fn shell_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        if c == '\'' || c == '"' {
            let quote = c;
            let mut token = String::new();
            for c in chars.by_ref() {
                if c == quote {
                    break;
                }
                token.push(c);
            }
            tokens.push(token);
        } else {
            let mut token = String::from(c);
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() {
                    break;
                }
                token.push(chars.next().unwrap());
            }
            tokens.push(token);
        }
    }
    tokens
}

fn random_pattern(rng: &mut Rng) -> Vec<u8> {
    const PIECES: [&[u8]; 16] = [
        b"a",
        b"b",
        b"/",
        b"*",
        b"**",
        b"?",
        b"[ab]",
        b"[a-c]",
        b"[!a]",
        b"[[:digit:]]",
        b"\\*",
        b"\\",
        b"foo",
        b"**/",
        b"/*",
        b"[A-Z]",
    ];
    let n = 1 + rng.below(6);
    (0..n)
        .flat_map(|_| PIECES[rng.below(PIECES.len())])
        .copied()
        .collect()
}

fn random_text(rng: &mut Rng) -> Vec<u8> {
    const ALPHABET: &[u8] = b"abAB/.*?-9";
    let n = rng.below(12);
    (0..n)
        .map(|_| ALPHABET[rng.below(ALPHABET.len())])
        .collect()
}
