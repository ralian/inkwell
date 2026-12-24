# Git `dir`: finding untracked files

`inkwell::dir` walks the work tree and finds the files that are not in the
index, leaving out those that `.gitignore` and the like name, from `dir.c`.
`ink stage` uses it (`plan/stage.md`).

```rust
let excludes = Excludes::from_config(&found.config, &env.config).await?;
let mut seen = Seen::default();
let untracked = find_untracked(&repo, &index, &pathspec, Some(&excludes), &mut seen).await?;
```

`Untracked` has the files to add (`paths`), the ignored paths that a pathspec
names (`ignored`), for which `git add` fails, and what could not be read
(`problems`), about which git only warns. Without `Excludes`, nothing is
ignored, as with `git add --force`.

| Git | Rust |
|---|---|
| `setup_standard_excludes` | `Excludes::from_config` |
| `fill_directory` with `DIR_COLLECT_IGNORED`, then `prune_directory` | `find_untracked` |
| `treat_leading_path`, `read_directory_recursive`, `treat_path`, `treat_directory` | private |
| `prep_exclude`, `is_excluded` | private |
| `add_patterns_from_buffer`, `parse_path_pattern`, `last_matching_pattern_from_list` | private (`dir/ignore.rs`) |
| `simplify_away`, `exclude_matches_pathspec` | `Pathspec::could_match`, `Pathspec::names` (private) |
| `is_nonbare_repository_dir` | `setup::is_nonbare_repository` (private) |

The patterns that count are, the most important first: those of the
`.gitignore` files, from the path's own directory upwards; `info/exclude`; and
`core.excludesFile`, by default `git/ignore` in `$XDG_CONFIG_HOME` or
`~/.config`. A `.gitignore` that a sparse checkout left out is read from the
index.

The walk keeps a list of directories to search instead of calling itself, so
that deep trees do not use up the stack. Each directory has the patterns of its
own `.gitignore` and a link to those above, where git has a stack
(`struct exclude_stack`). An ignored directory is not searched, so nothing in it
can be brought back by a `!` pattern, as in git.

`dir/ignore.rs` also parses the patterns of `.gitattributes` for `attr`
(`plan/convert.md`), since both have the same syntax.

Another repository in the work tree is one result, with a `/` at the end, and
is not searched. Symbolic links are not followed.

## Differences from git

- **Excluded paths are not reported as ignored.** `git add . ':!x'` fails if
  `x` is ignored, although the pathspec leaves it out.
- **`core.ignoreCase` is refused**, since `name-hash` is not ported.
- **A directory that a sparse index has only as a whole is refused** if it is in
  the work tree and the pathspec can match something in it. Git expands the
  index.
- Not ported: the untracked cache, the other modes (`DIR_SHOW_IGNORED`,
  `DIR_SHOW_OTHER_DIRECTORIES` and so on, for `git status` and `git clean`),
  patterns from the command line, `git check-ignore`, and sparse checkout
  patterns.

## Tests

`rust/inkwell/tests/dir.rs` compares the files with
`git ls-files --others --exclude-standard`, for many patterns, and for many
pathspecs in three directories, and the ignored paths with `git add -n`. It
also covers nested repositories, submodules, symbolic links, sockets, unmerged
files and unreadable directories.
