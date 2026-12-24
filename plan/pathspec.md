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
| the check of `git add` that every pathspec matches something | `Pathspec::missing` |
| `simplify_away`, `exclude_matches_pathspec` | private, for `dir` and `stage` |
| `prefix_path_gently`, `normalize_path_copy_len` | private |

All magic is supported but `attr`: `top`, `literal`, `glob`, `icase`, `exclude`,
`prefix`, and the short forms `/`, `!` and `^`.

`matches` tells how a path matches, or `None`. What the path is (`Target`)
matters: `name/` matches a directory or a submodule, but not a file, and
`Target::Parent` asks whether something in a directory could match. `Seen`
collects over many paths which pathspecs have matched, for the error about
those that match nothing.

A tree is matched in the same way as the index: `stage::reset_to_tree` leaves
out directories in which nothing can match, and then matches the files. Git has
`tree_entry_interesting` for this.

## Differences from git

- **`:(attr:...)` is refused** (`PathspecError::Attributes`). Attributes can be
  looked up (`Repository::attributes`, `plan/convert.md`), but matching does not
  use them yet. That needs the repository and the index, which
  `Pathspec::matches` does not get.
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
