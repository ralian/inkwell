# Git `add` and `reset`: staging and unstaging

`ink stage` (`rust/inkwell-cli/src/stage.rs`) does what `git add` does, and
`ink unstage` (`unstage.rs`) what `git reset -- <pathspec>...` does. The parts
that do not print anything are in `inkwell::stage`:

```rust
for change in changed_files(&repo, &index, &pathspec).await? {
    match change {
        FileChange::Modified(path) => { index.add_file(&repo, &path, &options).await?; }
        FileChange::Deleted(path) => index.remove_path(&path)?,
    }
}
reset_to_tree(&repo, &mut index, Some(&tree), &pathspec, &mut seen).await?;
```

| Git | Rust |
|---|---|
| `run_diff_files`, `check_removed`, as `add_files_to_cache` uses them | `stage::changed_files` |
| `read_from_tree`, `update_index_from_diff` | `stage::reset_to_tree` |
| `fill_directory`, `prune_directory` | `dir::find_untracked` (`plan/dir.md`) |
| `die_path_inside_submodule` | `Pathspec::check_submodules`, `IndexState::submodule_of` |
| the check that every pathspec matches something | `Pathspec::missing` |
| the list of `ink unstage -i`, which git does not have | `stage::staged_changes` |
| `cmd_add`, `cmd_reset` | private, in `inkwell-cli` |

`ink stage` has `-A`, `-u`, `-f`, `-N`, `-n`, `-v` and `--ignore-errors`, and
follows `add.ignoreErrors`. `ink unstage` has `-q`. Both have `-i`, to choose files
from a list (`plan/terminal.md`). It takes whole files, and is not the menu of
`git add -i`.

Both commands have the same steps:

1. Find the repository (`Discovered`), and check for sparse checkouts.
2. Lock and read the index, and parse the pathspecs.
3. Change the index in memory. `ink stage` first takes the changed files, then
   the new ones. `ink unstage` takes the entries of the tree of `HEAD`, then
   refreshes the index, since the new entries have no stat data.
4. Write the index if it changed. If anything fails before, the lock is dropped
   and the index stays as it was. Blobs that were stored already stay too, as in
   git. `ink unstage` always writes the index, as git does.
5. Run the `post-index-change` hook if the index was written, unless
   `--no-hooks` is given, which git does not have (`plan/hook.md`).

Git finds changes by filling its diff queue: `add_files_to_cache` through
`run_diff_files`, and `git reset` through `do_diff_cache`, which needs
`unpack-trees`. Here `changed_files` goes through the index once, and
`reset_to_tree` compares the files of the tree with the index, so neither
`diff` nor `unpack-trees` is needed. `plan/call_flow.md` has both traces.

`changed_files` can name a file that turns out to be the same, for example one
that was written at the same time as the index. `add_file` then reports
`AddOutcome::Unchanged`.

## What is refused

- **Sparse checkouts** (`core.sparseCheckout`), since their patterns are not
  ported, and a sparse index.
- **`core.ignoreCase`**, in `ink stage`.
- **Files that need `ident`, another encoding, or a filter that is not
  configured** (`plan/convert.md`) and **submodules that are checked out**.
  `ink stage .` then fails and stages nothing, unless
  `--ignore-errors` is given.

## Differences from git

- **`ink unstage` always takes `HEAD`** and never changes a ref. Without
  pathspecs it is `git reset -- :/`, not `git reset`: `ORIG_HEAD` and the reflog
  stay as they are, and a merge is not given up.
- **`ink unstage` fails if a pathspec matches nothing**, in the index or in
  `HEAD`, and then changes nothing. `git reset` ignores that;
  `git restore --staged` fails too.
- After `ink unstage`, files that `ink stage` refuses can be listed as changed
  although they are not, since their contents cannot be compared.
- `ink stage ':(attr:...)'` also stages new files in directories without tracked
  files, which git leaves out (`plan/pathspec.md`).
- `ink stage -v` prints nothing if a pathspec is wrong. Git can print
  `remove 'x'` first, and then fail without doing it.
- Staging a resolved conflict does not record it for `git checkout -m`
  (`plan/read-cache.md`).
- Not ported: `-p`, `-i`, `-e`, `--chmod`, `--refresh`, `--renormalize`,
  `--sparse`, `--ignore-missing`, `--no-all`, `--pathspec-from-file`, and `-N` of
  `git reset`. `submodule.<name>.ignore` has no effect.

## Tests

`rust/inkwell-cli/tests/stage.rs` runs `ink` and git with the same index and
compares the index, the status, the output and the exit status. The work tree
has every kind of change: files that were edited, removed, replaced by
directories or links, unmerged, ignored, or marked with skip-worktree or
assume-unchanged. `rust/inkwell/tests/stage.rs` tests the library in the `sync`
and `async` builds.
