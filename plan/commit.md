# Git `commit`, `ident` and `hook`: making commits

`ink commit` (`rust/inkwell-cli/src/commit.rs`) does what `git commit` does
without paths. The parts that do not need a terminal are in the library:

```rust
let author = Ident::new(Role::Author, &config, &ident_env, now)?;
let commit = NewCommit { tree, parents, author: &author, committer: &committer, encoding, message: &message };
let committed = commit.write_to_head(&repo, head, b"commit").await?;
```

| Git | Rust |
|---|---|
| `fmt_ident`, `git_committer_info` | `ident::Ident::new`, `Ident::line` |
| `write_commit_tree`, `ensure_utf8`, `commit_tree_extended`, `update_head_with_reflog` | `commit::NewCommit::write_to_head` |
| `get_cleanup_mode`, `cleanup_message`, `message_is_empty` | `commit::Cleanup` |
| `strbuf_stripspace` | `commit::strip_space` |
| `find_hook`, `list_hooks` | `hook::find_hook` |
| `parse_date` | `date::parse_date` |
| `prepare_index`, `print_commit_summary` | private, in `ink commit` |
| `launch_editor` | private, in `inkwell-cli/src/editor.rs` |

## What is refused

`ink commit` makes no commit where git would do something that is not ported:

- **Hooks.** If a hook of `git commit` exists, one of these options is needed.
  `--no-verify` skips `pre-commit` and `commit-msg`, as in git. `--no-hooks`,
  which git does not have, also skips `prepare-commit-msg`, `post-commit`,
  `post-index-change` and `reference-transaction`. A hook in the configuration
  counts even if it is disabled.
- **Signing**, if `commit.gpgSign` is set, without `--no-gpg-sign`.
- **Concluding a merge, cherry-pick, revert or squash**: if `MERGE_HEAD`,
  `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `MERGE_MSG` or `SQUASH_MSG` exists.
- `commit.template` when the editor opens, and `core.commentChar=auto` with
  `--cleanup=strip` and a given message.

## Differences from git

- **There are fewer options**: no paths, `-a`, `--amend`, `--author`, `--date`,
  `--signoff`, `--fixup`, `--trailer` or `--dry-run`.
- **The editor does not show the status.** Below the usual hint there is only the
  branch. `commit.verbose` and `commit.status` have no effect.
- **The summary has no statistics**, and `nothing to commit` comes without the
  status. A message in another encoding is not converted for the summary.
- **DNS is not asked for the domain** of the computer. Without a configured
  address, `EMAIL`, `/etc/mailname` or a host name with a dot, there is no
  address, which is an error.
- `git maintenance` is not started, and `rerere` records nothing.

## Tests

`rust/inkwell-cli/tests/commit.rs` runs `git commit` and `ink commit` in the
same state and compares the commit's ID, the reflogs, the status, the exit
status, `COMMIT_EDITMSG` and the first line of the summary.
`rust/inkwell/tests/ident.rs` compares identities with `git var` for
combinations of settings and variables, and `strip_space` with
`git stripspace`.
