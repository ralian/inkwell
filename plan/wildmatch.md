# Git `wildmatch`

Git's `wildmatch.c` matches a string against a shell-style pattern: `?`,
`*`, `**`, `[...]` and `\`. libgit2's `src/util/wildmatch` is the same
matcher, imported from git. `inkwell::wildmatch` follows git's current
`wildmatch.c`.

`rust/inkwell/tests/wildmatch.rs` compares the result with git's
`wildmatch` for the cases in `git/t/t3070-wildmatch.sh`, every byte against
each `[:class:]`, and a set of generated patterns.

## API

| Git | Rust |
|---|---|
| `wildmatch(pattern, text, flags)` | `wildmatch::wildmatch`, `Some(())` on a match |
| `WM_CASEFOLD` | `wildmatch::CASEFOLD` |
| `WM_PATHNAME` | `wildmatch::PATHNAME` |
| `WM_MATCH` / `WM_NOMATCH` | `Some(())` / `None` |

`pathspec`, `dir` (`.gitignore`), `attr` (`.gitattributes`) and the conditions of
`includeIf` in `config` use it.

C reads `pattern` and `text` as NUL-terminated strings. Rust takes the
bytes of each slice.

## Character classes

Git's matcher uses the sane ctype macros for most classes, which match the
`u8` methods in `plan/ctype.md`. `[:space:]` uses `ctype::is_space` and
`[:print:]` uses `ctype::is_print`.

`sane-ctype.h` does not replace `isblank` or `isgraph`, so `[:blank:]` and
`[:graph:]` call the C library. In the C locale those are space or tab, and
`0x21..=0x7e`. The Rust matcher uses those sets.

`WM_CASEFOLD` lowercases letters in the pattern and the text before a
literal compare. Inside `[...]`, a range and `[:upper:]` also accept the
other case. A literal such as `[A]` still matches only `A`.
