# Conversion: `attr`, `convert` and filters

Status: **attributes, line endings and filters are ported, for storing and
writing files. `ident` and other encodings are not.**

`Discovered::find` takes the settings from the configuration
(`Conversion::from_config`), and `open` gives them to the `Repository`
(`with_conversion`).

`Repository::attributes` looks up a path (`inkwell::attr`, from `attr.c`), and
`AttrFiles` looks up many without reading the files again.
`Repository::hash_file` runs the filter and converts line endings
(`inkwell::convert` and the private `filter` and `pkt_line`).
`checkout::TreeSwitch` does the reverse (`plan/switch.md`). A file is refused with `Unsupported` only if its own attributes ask for something that is not
ported.

| Git | Rust |
|---|---|
| `git_check_attr`, `git_all_attrs` | `Repository::attributes`, `Attributes::get` and `iter` |
| `ATTR_TRUE`, `ATTR_FALSE`, `ATTR_UNSET` | `AttrState` |
| `struct attr_stack`, kept between paths | `AttrFiles` |
| `parse_attr_line`, `prepare_attr_stack`, `collect_some_attrs` | private |
| `core.autocrlf`, `core.eol`, `core.safecrlf` | `Conversion` |
| `convert_attrs`, `convert_to_git`, `crlf_to_git`, `gather_stats` | private, used by `hash_file` |
| `convert_to_working_tree_ca`, `crlf_to_worktree` | private, used by `TreeSwitch` |
| `git_attr_set_direction(GIT_ATTR_CHECKOUT)` | private, `AttrFiles::for_checkout` |
| `struct convert_driver`, `filter.<name>.*` | `FilterDriver`, `Conversion::filters` |
| `apply_filter`, `subprocess_start`, `packet_read` | private |
| "external filter failed" | `HashedFile::filter_error`, `AddedFile::filter_error`, `ProblemKind::NotFiltered` |
| the warnings of `core.safecrlf` | `HashedFile::eol_change`, `AddedFile::eol_change` |

## Differences from git

- **A file whose filter is not configured is not stored.** Git stores it
  unchanged, so without LFS installed it commits the large file itself, which is
  hard to undo. A filter counts as configured if it has a `clean`, `smudge` or
  `process` setting, even an empty one, so `filter.<name>.clean=` is the way to
  store files unchanged on purpose. Writing such a file is fine, as in git.
- **A `process` program that ends before it answers is an error**, as in git
  2.53. The newer source in `git/` stores the file unchanged if the filter is
  optional.
- A `process` program that sends a bad packet or an unknown capability counts as
  a failed filter. Git exits.
- Programs get `GIT_DIR` and `GIT_WORK_TREE` only if they would not find the
  repository from the top of the work tree, and never `GIT_PREFIX`.
- **Hashing caches nothing.** The attributes files are read again for each file
  that is hashed, so a change to them is always noticed. `ink stage -n` takes 0.6 s
  for 10,000 new files, and `git add -n` 0.1 s.
- **What is ignored is not reported**: attributes files that cannot be read or
  are symbolic links, and lines with a bad attribute name, a negative pattern,
  or a macro where none is allowed.
- A byte order mark is also skipped in a `.gitattributes` that is read from the
  index.
- `attr.tree` and `GIT_ATTR_SOURCE` are refused, and so are attributes in a
  directory that a sparse index has only as a whole.
- `builtin_objectmode` is only known in pathspecs (`plan/pathspec.md`).
- `ink stage` has no `--renormalize`; the library does
  (`AddFileOptions::renormalize`).

## Order

1. **`attr` and line endings**: done.
2. **Filters**: done.
3. **`ident`**.
4. **`working-tree-encoding`**, which needs an encoding library that agrees
   with git's use of `iconv`.

`:(attr)` pathspecs need only the lookup, and are done (`plan/pathspec.md`).

Cleaning (work tree to object) is for `ink stage`, and smudging (object to work
tree) for `ink switch`.

## How filters run

- **One command per file** (`clean`, `smudge`). The contents go to its standard input
  while its output is read. `%f` in the command is the quoted path.
- **`process`** is one program for all files (protocol `git-filter-client`,
  version 2). For smudging it also gets the ref, the commit and the blob. If it
  is set, `clean` and `smudge` are not used. A program that
  answers `abort` is not asked again. One that breaks the protocol is killed,
  and started again for the next file.
- **`Repository` owns the programs.** Dropping it closes their input and waits
  for them to end.
- **No program runs unless the caller passed it** in `Conversion::filters`.
  `Discovered::open` passes those of the configuration.
- **Failures.** If an optional filter fails, the file is stored or written
  unfiltered, and the reason is returned, which `ink` prints. If
  `filter.<name>.required` is set, as Git LFS does, it is an error.
- **Filters block**, one at a time. The `async` build runs them on a thread for
  blocking work (`spawn_blocking`).
- **`delay`** lets a program answer later, so that LFS can download several
  files at once. It is offered but never used.

## Tests

`rust/inkwell/tests/convert.rs` compares attributes with `git check-attr`, for
many lines and for every place that a file can be in. It compares the stored
blobs and the warnings with `git add`, for combinations of attributes, settings
and contents, over new files and over blobs that have CRLF.

`rust/inkwell/tests/filter.rs` compares the blobs that `git add` stores for
commands that work, fail or do nothing, and for `tests/filter.py`, a `process`
program that can misbehave. That program's log shows that it is started and
asked as by git. Git LFS 3.7.1 was tried by hand: `ink stage` gives the same
index as `git add`. Writing files is tested with `ink switch`
(`plan/switch.md`).
