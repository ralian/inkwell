# Regular expressions and the `regex` crate

Git and libgit2 compile regular expressions with POSIX `regcomp` /
`regexec`, and optionally with PCRE or PCRE2. `rust/inkwell` does not port
those engines. Callers use the `regex` crate. Byte haystacks use
`regex::bytes`. libgit2 `src/util/regexp` stays in the conversion lists
because it is the library's regex API, the same way `block-sha1/sha1`
stays after the `sha1` crate replacement.

`regex` 1.13 is a dependency of `inkwell-vcs`. Matching is linear time
and already SIMD in the crate (`memchr`, Teddy / Aho-Corasick for
literals). No `unsafe` in `inkwell`.

## Where git and libgit2 use regex

| Component | Engine | Notes |
|---|---|---|
| libgit2 `src/util/regexp` | POSIX ERE (`REG_EXTENDED`), or PCRE / PCRE2 | `GIT_REGEXP_ICASE` is the only flag. Default Unix build is `regcomp_l`. |
| git `grep` | POSIX BRE by default, ERE with `-E`, PCRE2 with `-P` | Always `REG_NEWLINE`. Fixed strings skip the regex engine. |
| git `diffcore-pickaxe` | POSIX ERE + `REG_NEWLINE` for `-G`; BRE + `REG_NEWLINE` for case-insensitive `-S` | |
| git `diff` `-I` / `--ignore-matching-lines` | POSIX ERE + `REG_NEWLINE` | Compiled in `diff.c`, matched per line in `xdiff`. |
| git `userdiff`, `xdiff-interface` hunk headers | POSIX ERE, optional `REG_ICASE` | Word regexes include `[\xc0-\xff][\x80-\xbf]+` for UTF-8 bytes. |
| git `line-range` (`-L`) | POSIX BRE + `REG_NEWLINE` | |
| git `object-name`, `pseudo-merge`, `range-diff` | POSIX ERE | |

## Crate mapping

| C | Rust |
|---|---|
| `regex_t` / `git_regexp` | `regex::bytes::Regex` |
| `regcomp` / `git_regexp_compile` | `regex::bytes::RegexBuilder` |
| `REG_ICASE` / `GIT_REGEXP_ICASE` | `.case_insensitive(true)` |
| `REG_NEWLINE` | `.multi_line(true)` and `.crlf(false)`; `.` still does not match `\n` unless `(?s)` |
| `regexec` / `git_regexp_match` | `Regex::is_match` |
| `regexec` captures / `git_regexp_search` | `Regex::captures` |
| `regfree` / `git_regexp_dispose` | `Drop` |

Git and libgit2 match bytes, including invalid UTF-8 and the userdiff
UTF-8 byte class. Build with `.unicode(false)` so `.` and classes are
bytes, not Unicode scalar values. POSIX `[[:digit:]]` and `[[:alpha:]]`
then match ASCII, which is what libgit2's locale tests check after
forcing a UTF-8 locale off the pattern.

## Syntax that is not a drop-in

The `regex` crate is not POSIX BRE, POSIX ERE, or PCRE:

- No backreferences. The crate rejects them at compile time.
- BRE treats `\(` `\)` `\{` as special; the crate uses ERE-like
  `(`, `)`, `{`.
- Look-around and some PCRE2 constructs are absent.
- Capture and leftmost-longest rules can differ from POSIX.

When a component is converted, check its patterns against the C engine
the same way `plan/block-sha1.md` checks `sha1` against `block-sha1`.

`object-name` (`:/text`, `^{/text}`) is the first to use the crate. Its
patterns are bytes, unless they contain non-ASCII characters: then they are
Unicode, so that a character counts as one. `.` also matches a newline, as in
POSIX without `REG_NEWLINE`. Patterns that only POSIX or only the crate
accepts are not translated.

Git `grep -P` stays a PCRE2 dialect; if a pattern uses a feature the
crate lacks, that pattern needs a documented fallback.

`inkwell::xdiff` currently takes `ignore_regex` as line predicates, so
the xdiff port itself does not depend on an engine. Callers that
implement `-I` compile those patterns with `regex::bytes`.

## SIMD

See `plan/simd.md`. Use the crate; do not add regex SIMD of our own.
