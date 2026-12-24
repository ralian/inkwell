# Git `pathspec`: limiting a command to some paths

`inkwell::pathspec` reads pathspecs such as `src`, `*.rs`, `:(icase)readme`,
`:(attr:text)` and `:!target`, from `pathspec.c`, and matches paths with them, from
`dir.c`.
`ink stage` and `ink unstage` use it.

```rust
let global = GlobalMagic::from_vars(|name| std::env::var_os(name))?;
let pathspec = Pathspec::parse(&specs, &prefix, &worktree, global).await?;
pathspec.check_symlinks(&worktree).await?;
let mut seen = Seen::default();
let mut files = AttrFiles::new(&repo, &index);
for entry in index.entries() {
    let kind = pathspec.matches_entry(entry, &mut files, &mut seen).await?;
}
```

| Git | Rust |
|---|---|
| `parse_pathspec` with `PATHSPEC_PREFER_FULL` | `Pathspec::parse` |
| `PATHSPEC_SYMLINK_LEADING_PATH` | `Pathspec::check_symlinks` |
| `GIT_LITERAL_PATHSPECS` and the like | `GlobalMagic` |
| `match_pathspec`, `match_leading_pathspec` | `Pathspec::matches`, `matches_and_mark` with a `Target` |
| `ce_path_match` | `Pathspec::matches_entry` |
| `parse_pathspec_attr_match`, `match_pathspec_attrs` | private |
| `git_check_attr` for many paths | `attr::AttrFiles` |
| `MATCHED_*` | `MatchKind` |
| `seen`, `report_path_error` | `Seen`, `Pathspec::unmatched` |
| `die_path_inside_submodule` | `Pathspec::check_submodules` |
| `common_prefix` | `Pathspec::common_prefix` |
| the check of `git add` that every pathspec matches something | `Pathspec::missing` |
| `simplify_away`, `exclude_matches_pathspec` | private, for `dir` and `stage` |
| `prefix_path_gently`, `normalize_path_copy_len` | private |

All magic is supported: `top`, `literal`, `glob`, `icase`, `attr`, `exclude`,
`prefix`, and the short forms `/`, `!` and `^`.

`matches` tells how a path matches, or `None`. What the path is (`Target`)
matters: `name/` matches a directory or a submodule, but not a file, and
`Target::Parent` asks whether something in a directory could match. `Seen`
collects over many paths which pathspecs have matched, for the error about
those that match nothing.

A tree is matched in the same way as the index: `stage::reset_to_tree` leaves
out directories in which nothing can match, and then matches the files. Git has
`tree_entry_interesting` for this.

## Attributes

`:(attr:text -diff !eol merge=union)src` matches the files in `src` that have all
of these attributes. `Item::has_attributes` checks them after the path has
matched, so that attributes are looked up only if they matter. Git does it
first, with the same result.

Matching can therefore fail, and it is async in the async build. It takes an
`AttrFiles`, which has the repository and the index, and reads each attributes
file once. Make a new one after the files or the index change. Without `attr` in
a pathspec it reads nothing.

`builtin_objectmode` is the mode of the file in the work tree, such as `100755`.
As in git, it is an error if the file does not exist. Only pathspecs know this
attribute; `Repository::attributes` does not have it.

What cannot be looked up fails with `Unsupported` (`plan/convert.md`): `attr.tree`,
and directories that a sparse index has only as a whole.

## Differences from git

- **`:(attr)` finds new files in new directories.** Before git looks into a
  directory without tracked files, it checks the attributes of the directory
  itself. `git add ':(attr:foo)'` with `*.c foo` therefore leaves out `new/a.c`
  without a message, and an exclusion can leave out a whole directory. Here only
  the attributes of the files count (`Target::Parent`).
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
exclusions, absolute paths, attributes and every combination of the variables.
Symbolic links are compared with `git add -n`. `rust/inkwell-cli/tests/stage.rs`
has `:(attr)` in `ink stage` and `ink unstage`.
