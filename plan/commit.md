# Git `commit` and `ident`: making commits

`ink commit` (`rust/inkwell-cli/src/commit.rs`) does what `git commit` does
without paths. The parts that do not need a terminal are in the library:

```rust
let author = Ident::new(Role::Author, &config, &ident_env, now)?;
let commit = NewCommit { tree, parents, author: &author, committer: &committer, encoding, extra_headers: b"", message: &message };
let committed = commit.write_to_head(&repo, head, b"commit").await?;
```

| Git | Rust |
|---|---|
| `fmt_ident`, `git_committer_info` | `ident::Ident::new`, `Ident::line` |
| `GIT_AUTHOR_*`, `GIT_COMMITTER_*`, `EMAIL`, `getpwuid`, `/etc/mailname` | `ident::IdentEnv` |
| `write_commit_tree`, `ensure_utf8`, `commit_tree_extended`, `update_head_with_reflog` | `commit::NewCommit::write_to_head` |
| `read_commit_message`, `read_commit_extra_headers` | `commit::Replaced::read`, for `--amend` |
| `split_ident_line`, `determine_author_info` | `ident::IdentVars::from_line` |
| `get_cleanup_mode`, `cleanup_message`, `message_is_empty` | `commit::Cleanup` |
| `strbuf_stripspace` | `commit::strip_space` |
| `strbuf_add_commented_lines`, `wt_status_append_cut_line`, `core.commentString` | `commit::commented`, `cut_line`, `comment_prefix` |
| `i18n.commitEncoding` | `commit::commit_encoding` |
| `determine_whence`, `wt_status_get_state` | `commit::unfinished_operation` |
| `parse_date` | `date::parse_date` |
| `prepare_index`, `print_commit_summary` | private, in `ink commit` |
| `launch_editor` | private, in `inkwell-cli/src/editor.rs` |

## How a commit is made

1. Find the repository, and check that nothing is needed that is refused (below).
   Nothing is changed before this.
2. Take the author and the committer from the configuration and the
   environment, with the same time for both, and look up the commit of `HEAD`.
3. Lock the index, refresh it, write its trees, and write the index with the
   IDs of the trees (`cache_tree`). The lock ends here, as in git, so the index
   can change while an editor is open. The commit has what was staged before.
   Then run `pre-commit`. If there was such a hook, read the index again, since
   the hook may have staged something.
4. Fail if the tree is that of `HEAD`, without `--allow-empty`. Git asks its diff
   code (`index_differs_from`) instead of comparing IDs.
5. Write `COMMIT_EDITMSG`, run `prepare-commit-msg`, open the editor unless there
   is `-m` or `-F`, and run `commit-msg`. Then read the file again and clean up
   the message.
6. `NewCommit::write_to_head` stores the commit and moves the branch, if `HEAD`
   still has the commit of step 2. `HEAD` is in the same transaction, so the
   reflogs of both get the entry. `GIT_REFLOG_ACTION` can change its first word.
7. Run `post-commit`, and print the summary.

`plan/hook.md` describes the hooks.

**Amending.** `--amend` makes a commit that takes the place of the last one:

- It gets the parents of the old commit, its author and date, and its message
  unless there is `-m` or `-F`. The committer is new. `GIT_AUTHOR_*` do not
  count, except for the date if the old one is damaged.
- `--no-edit` keeps the message without opening an editor. As in git, it is
  still cleaned up.
- Other headers of the old commit are kept, such as `mergetag`. Signatures
  (`gpgsig`) are not, since they would not match.
- Step 4 compares with the parent instead of `HEAD`. A merge may be the same as
  its parent.
- The reflog says `commit (amend)`. Nothing else keeps the old commit.
- `prepare-commit-msg` gets `commit HEAD`, unless there is `-m` or `-F`. The
  `post-rewrite` hook runs after `post-commit`.
- At the boundary of a shallow clone the new commit has no parents, as in git:
  the parents are not there, and only the old commit is listed in `shallow`.

**Messages.** A message with a NUL byte is refused. One that is not valid UTF-8 is
taken for Latin-1, with a warning, unless `i18n.commitEncoding` names another
encoding.

**The editor** is the first of `GIT_EDITOR`, `core.editor`, `VISUAL`, `EDITOR` and
`vi`. On a dumb terminal, `VISUAL` and `vi` are left out. It is run by `sh`, with
`GIT_INDEX_FILE` and `GIT_AUTHOR_*` set. `ink` ignores `SIGINT` and `SIGQUIT`
meanwhile, so that Ctrl-C is left to the editor.

**Exit status.** 1 if there is nothing to commit, the message is empty, or the
editor or a hook fails, and 128 for other errors, as in git. That includes a
`reference-transaction` hook that refuses the update.

## What is refused

`ink commit` makes no commit where git would do something that is not ported:

- **Signing**, if `commit.gpgSign` is set, without `--no-gpg-sign`.
- **Concluding a merge, cherry-pick, revert or squash**: if `MERGE_HEAD`,
  `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `MERGE_MSG` or `SQUASH_MSG` exists.
- **Amending a commit in another encoding**, if the author, or the message that
  is kept, is not ASCII. Git converts them with `iconv`.
- **Copying notes** when amending, if `notes.rewriteRef` is set and there are
  notes, unless `notes.rewrite.amend` is `false`.
- `commit.template` when the editor opens without `--amend`.
- `core.commentChar=auto` with `--cleanup=strip` and no editor, or with `--amend`
  if a line of the message starts with `#`.

## Differences from git

- **There are fewer options**: no paths, `-a`, `--author`, `--date`,
  `--reset-author`, `-C`, `-c`, `--signoff`, `--fixup`, `--trailer` or `--dry-run`.
- **The editor does not show the status.** Below the usual hint there is only the
  branch, and the author's date with `--amend`. `commit.verbose` and
  `commit.status` have no effect.
- **The summary has no statistics**, and `nothing to commit` comes without the
  status. A message in another encoding is not converted for the summary.
- **DNS is not asked for the domain** of the computer. Without a configured
  address, `EMAIL`, `/etc/mailname` or a host name with a dot, there is no
  address, which is an error.
- `git maintenance` is not started, and `rerere` records nothing.

## Tests

`rust/inkwell-cli/tests/commit.rs` runs `git commit` and `ink commit` in the
same state and compares the commit's ID, the reflogs, the status, the exit
status, `COMMIT_EDITMSG` and the first line of the summary. It only runs on Unix.
`rust/inkwell/tests/ident.rs` compares identities with `git var` for
combinations of settings and variables, and `strip_space` with
`git stripspace`.
