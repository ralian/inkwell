# Git `hook`: running hooks

`rust/inkwell/src/hook.rs` runs the programs that a user wants to run at some
event, such as `pre-commit`. `ink stage`, `ink unstage`,
`ink commit` and `ink switch` run the same hooks as `git add`, `git reset`,
`git commit` and `git switch`.

```rust
let hooks = Arc::new(Hooks::from_config(&found, &env.config).await?);
let run = hooks.run("commit-msg", HookInput::new([&file])).await;
let repo = found.open().await?.with_hooks(hooks); // for `reference-transaction`
```

| Git | Rust |
|---|---|
| `hook_config_cache`, `build_hook_config_map`, `core.hooksPath` | `Hooks::from_config` |
| `find_hook`, `list_hooks` | private, in `Hooks::run` |
| `struct run_hooks_opt` | `HookInput` |
| `run_hooks_opt`, `run_hooks_l` | `Hooks::run`, which returns a `HookRun` |
| the hint about files that are not executable | `Hooks::ignored_file`; `ink` prints it |
| `run_transaction_hook` | private, in `refs/files/update.rs` |
| `run_commit_hook` | private, in `ink commit` |

## How hooks run

- First those in the configuration (`hook.<name>.command`), in its order, then
  the file in the hooks directory. All of them run, even if one fails.
- They start at the top of the work tree, or in the git directory if there is no
  work tree.
- What they print goes to standard error.
- `GIT_PREFIX` is always set. `GIT_DIR` and `GIT_WORK_TREE` are only set if the
  git directory is not `.git` at the top.
- A script without a `#!` line is run by `sh`. On Windows `sh` runs all files, so
  it has to be in `PATH`, as it is in Git Bash.

`HookRun::failed` says that a hook failed or could not be started. The caller
decides what that means. The library prints nothing.

## Which hooks run

| Event | When | Arguments | If it fails |
|---|---|---|---|
| `post-index-change` | after the index was written | `0 0`; `0 1` in `ink unstage`, `1 0` in `ink switch` | ignored |
| `pre-commit` | after that | none | no commit, exit status 1 |
| `prepare-commit-msg` | before the editor | `COMMIT_EDITMSG`, and `message` with `-m` or `-F`, or `commit HEAD` with `--amend` | no commit, exit status 1 |
| `commit-msg` | after the editor | `COMMIT_EDITMSG` | no commit, exit status 1 |
| `reference-transaction` | in each phase of a ref update | the phase | no commit, exit status 128, in `preparing` and `prepared`; otherwise ignored |
| `post-commit` | before the summary | none | ignored |
| `post-rewrite` | after that, with `--amend` | `amend`; the old and the new ID as input | ignored |
| `post-checkout` | at the end of `ink switch` | the old and the new ID, and `1` | exit status 1, but the switch stays |

`--no-verify` skips `pre-commit` and `commit-msg`, as in git. `--no-hooks`, which
git does not have, skips all of them.

**The library runs no hooks by itself.** `reference-transaction` runs only for a
ref store that was given the hooks (`Repository::with_hooks`). Writing the index
runs nothing: `IndexState::write_locked` returns whether it was written, and the
caller runs `post-index-change`. So Python runs no hooks at all.

## Differences from git

- **Hooks run one after the other.** `hook.jobs` and `hook.<name>.parallel` have
  no effect.
- **A bad hook in the configuration is found at the start**, before anything
  changes, even if its event never comes. Git finds it at the first event.
- **`PATH` is not changed.** Git puts its own directory of programs first.
- **`hooksPath = .` works.** Git then looks for the hook in `PATH`.
- **`reference-transaction` runs once per transaction.** Git runs it again for
  `packed-refs` when it deletes refs, and once more after a commit, to delete
  `AUTO_MERGE`, which `ink` never writes. `ink switch` removes that file without
  a transaction.
- **`ink commit` checks for "nothing to commit" after `pre-commit`**, with what
  the hook staged.
- If a signal kills `ink` while a hook runs, locks can stay behind
  (`plan/lockfile.md`).

Hooks in the configuration and the phase `preparing` are in the sources in
`git/`, but not yet in git 2.53.

## Tests

`rust/inkwell-cli/tests/switch.rs` compares the hooks of `ink switch`.

`rust/inkwell-cli/tests/hooks.rs` runs git and `ink` in the same state, with
hooks that record their arguments, environment, input and directory, and
compares the records, the exit status and the commits. With a git that has no
hooks in the configuration, those are only tested without a comparison. It only
runs on Unix. `rust/inkwell/tests/hook.rs` tests the library in both builds.
