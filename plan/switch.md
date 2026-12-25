# Git `switch`: changing branches

`ink switch` (`rust/inkwell-cli/src/switch.rs`) does what `git switch` does. The
part that changes the index and the files is `inkwell::checkout`:

```rust
let change = TreeSwitch { old, new, local_changes: LocalChanges::Keep, .. };
match change.apply(&repo, &mut index).await {
    Ok(problems) => { /* the index and the files have changed */ }
    Err(CheckoutError::Rejected(paths)) => { /* nothing has */ }
    Err(CheckoutError::Io(error)) => { /* nothing has */ }
}
```

| Git | Rust |
|---|---|
| `unpack_trees`, `struct unpack_trees_options` | `TreeSwitch` |
| `twoway_merge`, `oneway_merge` with `reset` | private, in `checkout/merge.rs` |
| `verify_uptodate`, `verify_absent` | private, in `checkout/check.rs` |
| `check_updates`, `checkout_entry`, `unlink_entry` | private, in `checkout/write.rs` |
| `enum unpack_trees_error_types` | `Obstacle` |
| `show_local_changes` | `checkout::local_changes` |
| `setup_tracking`, `install_branch_config` | `branch::Upstream` |
| `wt_status_get_state`, `remove_branch_state` | `branch::Operation`, `branch::remove_branch_state` |
| `die_if_checked_out` | `branch::worktree_using` |
| `unique_tracking_name` | `Tracking::stored_refs` |
| `limit_list`, for `stat_tracking_info` and `orphaned_commit_warning` | `commit_reach::only_reachable_from` |
| `cmd_switch`, `checkout_main` | private, in `inkwell-cli` |

`ink switch` has `-c`, `-C`, `-d`, `--orphan`, `--discard-changes`, `-f`,
`--guess`, `--no-guess`, `-t`, `--no-track`, `--ignore-other-worktrees` and `-q`.
`-i`, which git does not have, shows a list of the local branches
(`plan/terminal.md`). It is the default in a terminal if there is no branch, and
no `-c`, `-C`, `--orphan`, `-t` or `-d`; git fails then, as `ink` does elsewhere.
`-` is the branch before. It follows `checkout.guess`, `checkout.defaultRemote`,
`branch.autoSetupMerge`, `branch.autoSetupRebase` and the `advice` settings.

## Steps

1. Find the commit or branch by its name. If there is none, look for a branch of
   a remote with the same name.
2. Refuse what cannot work: a bad name, a merge or rebase that is not finished,
   a branch that another work tree uses.
3. Lock, read and refresh the index.
4. Compare the two trees, and decide what to do with each path that differs. The
   index has to agree with the old or the new tree there.
5. Check that no file is lost: local changes, untracked files, and the directory
   the user is in. All that are in the way are listed.
6. Find out how to convert the new files.
7. Remove files, then directories that are empty, then write files.
8. Write the index, with the stat data of the new files.
9. Make the new branch and its upstream, then move `HEAD`.
10. Run `post-checkout`, unless `--no-hooks` is given (`plan/hook.md`).

Nothing is changed before step 7. After that `ink switch` goes on to the end, as
git does: a file that cannot be written is reported, and the exit status is 1.

`-c` without a start point skips steps 3 to 8.

## How it differs inside

Git walks the trees and the index together and builds a new index as it goes.
Here the trees are read into maps from paths to entries, and directories that
are the same in both are not read. The work goes by whole paths, so a file that
becomes a directory needs no special case.

A `.gitattributes` in the index counts before the one in the work tree, as in
git, since the files may not be there yet.

`branch.<name>.remote` and `merge` are the only settings that are written. The
rest of `.git/config` keeps its text (`plan/config.md`).

## What is refused

Before anything is changed:

- **Sparse checkouts** (`core.sparseCheckout`), a sparse index, and
  **`core.ignoreCase`**.
- **New files that need `ident` or another encoding** (`plan/convert.md`).
- **`branch.autoSetupMerge=inherit`**, unless `--track` or `--no-track` is given.
- **Symbolic links on Windows**, unless `core.symlinks` is false.
- **Trees with a path that git does not allow**, or with the same name twice.

## Differences from git

- **Staged files are not dropped.** If the new branch has a file where a
  directory with newly staged files is, or the other way around, git removes
  them from the index and the work tree. `ink switch` lists them and stops.
- **Problems with the upstream are found first**, such as a start point that is
  not a branch with `--track`, or a name that is also a tag. Git fails after it
  has changed the files.
- **`--discard-changes` lists all untracked files in the way.** Git names one.
- **A required filter that fails does not stop the switch.** The file is
  missing and the exit status is 1. Git stops halfway, with the old `HEAD`.
- Changes inside submodules that are checked out are not in the list of local
  changes. Submodules are not updated, which git does not do either by default.
- Files are written one after the other (`checkout.workers` has no effect), and
  filters may not delay their answers.
- Some messages have other words, for example those about files that cannot be
  written. A warning about an ambiguous name is not repeated.
- Not ported: `-m`, `--conflict`, `--recurse-submodules`, `--progress`,
  `--no-overwrite-ignore` and `--track=inherit`.

## Tests

`rust/inkwell-cli/tests/switch.rs` runs git and `ink` in copies of the same
repository. It compares the files with their permissions, the index, the refs,
the reflogs, the configuration, the output and the exit status.

`rust/inkwell/tests/checkout.rs` compares random trees and local changes with
`git read-tree -m -u`, with paths that are files in one tree and directories in
the other. It compares `only_reachable_from` with `git rev-list`, and what a
`process` filter is asked with `git switch`. It runs in the `sync` and `async`
builds.
