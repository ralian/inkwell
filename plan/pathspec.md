# Git `pathspec`: limiting a command to some paths

`inkwell::pathspec` reads pathspecs such as `src`, `*.rs`, `:(icase)readme` and
`:!target`, from `pathspec.c`, and matches paths with them, from `dir.c`.
`ink stage` and `ink unstage` use it.

```rust
let global = GlobalMagic::from_vars(|name| std::env::var_os(name))?;
let pathspec = Pathspec::parse(&specs, &prefix, &worktree, global).await?;
pathspec.check_symlinks(&worktree).await?;
let mut seen = Seen::default();
let staged = index.entries().iter().filter(|entry| pathspec.matches_entry(entry, &mut seen).is_some());
```

| Git | Rust |
|---|---|
| `parse_pathspec` with `PATHSPEC_PREFER_FULL` | `Pathspec::parse` |
| `PATHSPEC_SYMLINK_LEADING_PATH` | `Pathspec::check_symlinks` |
| `GIT_LITERAL_PATHSPECS` and the like | `GlobalMagic` |
| `match_pathspec`, `match_leading_pathspec` | `Pathspec::matches`, `matches_and_mark` with a `Target` |
| `ce_path_match` | `Pathspec::matches_entry` |
| `MATCHED_*` | `MatchKind` |
| `seen`, `report_path_error` | `Seen`, `Pathspec::unmatched` |
| `die_path_inside_submodule` | `Pathspec::check_submodules` |
| `common_prefix` | `Pathspec::common_prefix` |
| `prefix_path_gently`, `normalize_path_copy_len` | private |

All magic is supported but `attr`: `top`, `literal`, `glob`, `icase`, `exclude`,
`prefix`, and the short forms `/`, `!` and `^`.

## Differences from git

- **`:(attr:...)` is refused**, since `attr` is not ported.
- **`:(icase)` finds all files it names.** Once a pathspec without wildcards has
  matched exactly, git does not try it again if it also has to report those that
  match nothing. So `git add ':(icase)readme'` adds only one of `README` and
  `readme`.
- **Exclusions are matched against the whole path**, as in git since commit
  `16abad3360`. Before, `a/b a/c :!x/b` left out `a/b`.
- Absolute paths are compared exactly with the work tree, even with
  `core.ignoreCase`. Symbolic links that lead to it are followed.
- Not ported: `--pathspec-from-file`, a depth limit (`PATHSPEC_MAXDEPTH`),
  `PATHSPEC_PREFER_CWD`, and expanding a sparse index
  (`pathspec_needs_expanded_index`).

## Tests

`rust/inkwell/tests/pathspec.rs` compares the matching files and the unmatched
pathspecs with `git ls-files`, for many pathspecs in three directories, with
exclusions, absolute paths and every combination of the variables. Symbolic
links are compared with `git add -n`.
