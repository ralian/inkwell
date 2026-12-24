# Call flow of common git commands

Git's command-line interface (`builtin/`) is not ported as such, but each
`cmd_*` function is a short script over the library components we do port. The
few commands that work from end to end are in `rust/inkwell-cli`, whose program
is `ink`. This page traces common commands from `cmd_*` down to the components
in `plan/plan.md`, to show which components each command needs and in what order
they are reached. That tells us which slice of the plan has to be done before a
command works end to end on Rust.

The first five are porcelain (`add`, `reset` with paths, `commit`, `switch`,
`clone`). The rest are plumbing (`cat-file`, `unpack-objects`, `hash-object -w`,
`ls-tree`, `mktag`, `show-ref`, `update-ref`): each one exercises a single
layer, which makes them the natural first end-to-end tests for the Rust
object store and ref store.

The traces follow the code in `git/` as checked out. They keep the default
path (no `--patch`, sparse checkout, submodules, or partial clone) and leave out
option parsing, tracing, and error paths. What every command does first, finding the repository and reading the configuration, is in a trace of
its own. A function name is followed by its file when it is the first call into
that file. `[bin]` marks code in `builtin/` or another excluded program.

The last column shows what `rust/inkwell` has:

- **ported**: works, here or through a crate, within the limits on the
  matching page in `plan/`. A reason in parentheses says where it differs.
- **partly**: only the named part works, or it covers fewer cases.
- **refused**: recognized, and reported as an error.
- **not needed**: will not be ported. Something else does its work, or there is
  no work left; the reason is in parentheses.
- Nothing: not ported.

For a line with `[bin]`, the status is that of the `ink` command.

## What works today

`ink stage`, `ink unstage` (`plan/stage.md`), `ink commit` (`plan/commit.md`)
and `ink switch` (`plan/switch.md`) work from end to end. No other command does, because
formatting, printing and the commands themselves are not ported. What works is
the part of each command between them:

| Command | Works now | Missing |
|---|---|---|
| `git add` | everything for plain files, by pathspec, with `.gitignore`, attributes, line endings and filters (Rust) | `ident` and encodings, submodules that are checked out, sparse checkouts, `core.ignoreCase`, `-p` |
| `git reset -- <pathspec>` | everything for plain files, back to `HEAD` (Rust) | other trees than `HEAD` in `ink unstage`, sparse checkouts, `-p`, `-N` |
| `git commit` | everything for a plain commit, with `-m`, `-F` or an editor, and `--amend` (Rust) | paths, `-a`, signing, concluding merges, statistics in the summary |
| `git switch` | everything for plain files, with `-c`, `-C`, `-d`, `--orphan`, `--discard-changes`, branches of remotes and upstreams (Rust) | `ident` and encodings, `-m`, submodules, sparse checkouts, `core.ignoreCase` |
| `git clone` | nothing on its own; the object, delta, index and checkout pieces are ready | creating a repository (`setup`), writing `config`, transport, `fetch-pack`, `index-pack` |
| `git cat-file` | type and contents of an object by any name, loose or packed | printing trees, sizes without reading, replaced objects |
| `git unpack-objects` | inflating, applying deltas and storing objects | reading a pack from a stream: packs are only read with their index |
| `git hash-object -w` | bytes of any type; files as blobs, with line endings and filters applied (Rust) | `ident` and encodings, checking the syntax of trees, commits and tags, streaming |
| `git ls-tree` | the tree's raw contents by any name; its entries, and pathspecs to match them with (Rust) | recursion (only `reset_to_tree` has it, privately), printing |
| `git mktag` | storing the tag | checking it: any bytes are accepted (`fsck`) |
| `git show-ref` | listing refs by prefix, following symbolic refs, checking that objects exist, peeling tags, short IDs | matching patterns, printing |
| `git update-ref` | updates to objects by any name, deletions, old values, reflogs, checking the new object; the name for the reflog, the `reference-transaction` hook (Rust) | `prepare` |

Rows marked (Rust) have no Python binding yet. The rest also work in Python
through `inkwell.odb`, `inkwell.refs` and `inkwell.repository`.

So these workflows are possible:

1. **Store and read objects.** A blob, tree, commit and tag written through
   `FileObjectStore` pass `git fsck --strict`, can be checked out by git, and
   read back the same after `git gc`.
2. **Open a repository as git does.** `setup::Discovered` finds it from any
   directory in it, and opens it with the settings of its configuration
   (`plan/setup.md`, `plan/config.md`).
3. **Stage and unstage files, and write a tree.** `ink stage` and `ink unstage`,
   or `IndexState` with a `Repository`.
4. **Commit.** `ink commit`, or step 3 and `commit::NewCommit`, which moves the
   branch that `HEAD` points to, if it is still at the parent commit. Python can
   do this too, but has to write the trees itself
   (`tests/test_repository.py`).
5. **Change branches.** `ink switch`, or `checkout::TreeSwitch` for the index and
   the files.
6. **Manage refs.** Create, move, delete and list branches and tags, and read
   reflogs, in Rust or Python.
7. **Find objects by name.** Resolve what `git rev-parse` resolves to a single
   object, find merge bases and upstream branches, and shorten IDs and names
   of refs, in Rust or Python (`plan/object-name.md`).

What unblocks the most, in order:

- **`diff` and `pretty`**: `xdiff` is done. They give the statistics of
  `git commit`, and most of what other commands print. `ls-tree` and `cat-file`
  need less: `quote` and a printer for tree entries.

## Before every command

Find the repository, check that it may be used, and read its settings.

```text
run_builtin                                     [bin] git.c                  ported (each `ink` command does this itself)
├─ setup_git_directory                          setup.c                      ported (`Discovered::find`; no globals change)
│  ├─ repo_discover → repo_discovery_find_dir   setup.c                      ported
│  │  ├─ read_gitfile_gently, is_git_directory  setup.c                      ported
│  │  ├─ ensure_valid_ownership                 setup.c                      ported (safe.directory)
│  │  └─ read_and_verify_repository_format      setup.c → config.c           ported
│  ├─ apply_repository_format                   setup.c                      ported (`Discovered::open`; refuses reftable)
│  └─ setenv(GIT_PREFIX), chdir to the top                                   not needed (paths are absolute, `prefix` is a field)
├─ repo_config → config_with_options            config.c                     ported (`Config::read`)
│  ├─ do_git_config_sequence                    (system, user, repository, work tree, environment)  ported
│  └─ git_config_include                        (include, includeIf)         ported
└─ git_default_config, prepare_repo_settings    environment.c, repo-settings.c  ported (`from_config` of each type of settings)
```

Git reads settings into globals, through callbacks that each command passes to
`repo_config`. Here `Config` is a value, and each component takes its own
settings from it: `IndexConfig`, `FileRefOptions`, `SharedRepository`,
`Conversion`, `Excludes`, `NameSettings` and `Ident`.

**Components:** `setup`, `config`, `environment`, `repo-settings`, `parse`,
`path`, `wildmatch`.

## `git add <pathspec>`

Stat each matching file, hash its contents into a blob, and record the
blob in the index.

```text
cmd_add                                         [bin] builtin/add.c
├─ repo_hold_locked_index                       repository.c → lockfile.c → tempfile.c  ported
├─ parse_pathspec                               pathspec.c                   ported
├─ repo_read_index_preload                      preload-index.c              ported (on one thread)
│  └─ repo_read_index                           repository.c                 ported
│     └─ read_index_from → do_read_index        read-cache.c                 ported
│        ├─ xmmap(.git/index)                   wrapper.c                    ported (read into memory)
│        ├─ verify_hdr (trailing hash)          hash.c                       ported (sha1 / sha2 crates)
│        ├─ create_from_disk  (per entry)       read-cache.c, mem-pool.c     ported
│        └─ read_index_extension                 read-cache.c                 ported (plan/read-cache.md has a table)
│           ├─ cache_tree_read  (TREE)          cache-tree.c                 ported
│           ├─ read_untracked_extension (UNTR)  dir.c                        partly (kept as bytes; ewah ported)
│           └─ read_link_extension (link)       split-index.c                refused (split index)
├─ die_in_unpopulated_submodule                 submodule.c                  ported (`IndexState::submodule_of`)
├─ die_path_inside_submodule                    submodule.c                  ported (`Pathspec::check_submodules`)
├─ setup_standard_excludes                      dir.c                        ported (`Excludes`)
├─ fill_directory                               dir.c                        ported (without the untracked cache)
│  └─ read_directory → treat_path               dir.c                        ported
│     ├─ is_excluded (.gitignore)               dir.c → wildmatch.c          ported
│     └─ match_pathspec                         dir.c, pathspec.c            ported
│        └─ match_pathspec_attrs → git_check_attr pathspec.c, attr.c           ported (`:(attr)`, `attr::AttrFiles`)
├─ prune_directory                              [bin] → dir.c                ported (part of `dir::find_untracked`)
├─ find_pathspecs_matching_against_index        pathspec.c                   ported (`Pathspec::matches_entry`, `missing`)
├─ odb_transaction_begin                        odb/transaction.c            not needed (each object is stored at once)
├─ add_files_to_cache                           read-cache.c                 ported (tracked files)
│  ├─ repo_init_revisions, setup_revisions      revision.c                   not needed (no `struct rev_info`)
│  ├─ run_diff_files                            diff-lib.c                   ported (`stage::changed_files`)
│  │  └─ check_removed, ie_match_stat           diff-lib.c, read-cache.c     ported
│  └─ update_callback                           read-cache.c                 ported (then as in add_files, or removed)
├─ add_files                                    [bin]                        ported (new files)
│  ├─ add_file_to_index → add_to_index          read-cache.c                 ported
│  │  ├─ lstat, fill_stat_cache_info            statinfo.c                   ported
│  │  ├─ index_file_exists, ie_match_stat       name-hash.c, read-cache.c    ported (without core.ignoreCase)
│  │  ├─ index_path → index_fd → index_core     object-file.c                partly (refuses `ident` and encodings)
│  │  │  ├─ index_stream_convert_blob  (filtered) object-file.c              not needed (files are read into memory)
│  │  │  └─ index_mem                           object-file.c                partly (`Repository::hash_file`)
│  │  │     ├─ convert_to_git                   convert.c                    partly (refuses `ident` and encodings)
│  │  │     │  ├─ convert_attrs → git_check_attr attr.c                      ported (nothing is cached)
│  │  │     │  ├─ apply_filter                  convert.c                    ported (`filter`)
│  │  │     │  │  ├─ apply_single_file_filter   convert.c → run-command.c    ported (`std::process`)
│  │  │     │  │  └─ apply_multi_file_filter    sub-process.c, pkt-line.c    ported (without `delay`)
│  │  │     │  ├─ encode_to_git                 convert.c → utf8.c           refused
│  │  │     │  ├─ crlf_to_git                   convert.c                    ported
│  │  │     │  └─ ident_to_git                  convert.c                    refused
│  │  │     └─ odb_write_object_ext             odb.c                        ported
│  │  │        ├─ hash_object_file              object-file.c, hash.c        ported (sha1 / sha2 crates)
│  │  │        ├─ odb_freshen_object            odb.c                        ported (already stored: touch mtime)
│  │  │        └─ odb_source_loose_write_object odb/source-loose.c           ported
│  │  │           ├─ git_deflate                git-zlib.c                   ported
│  │  │           └─ finalize_object_file       object-file.c                ported (rename tmp → objects/xx/…)
│  │  └─ add_index_entry                        read-cache.c                 ported
│  │     └─ add_index_entry_with_check          (D/F conflict check, sorted insert)  ported
│  └─ check_embedded_repo                       [bin]                        refused (submodules that are checked out)
├─ odb_transaction_commit                       odb/transaction.c            not needed (as above)
└─ write_locked_index                           read-cache.c                 ported
   └─ do_write_locked_index → do_write_index                                 ported
      ├─ ce_write_entry  (per entry)            read-cache.c, csum-file.c    ported
      ├─ write_index_ext_header + cache_tree_write, write_untracked_extension, …  ported
      ├─ finalize_hashfile                      csum-file.c                  ported (hash crates)
      ├─ commit_locked_index → commit_lock_file lockfile.c                   ported (rename index.lock → index)
      └─ run_hooks_l("post-index-change")       hook.c → run-command.c       ported (`Hooks::run`, by `ink`)
```

`refresh_index` is only reached with `--refresh`. The library has it, but
`ink stage` has no such option.

An object transaction collects large files in one pack, and makes one `fsync`
for many objects if `core.fsyncMethod` is `batch`. `FileStore` stores each
object loose and does not call `fsync`, so it has nothing to collect.

Large files go a different way: past `core.bigFileThreshold`, `index_fd`
streams the file with `odb_transaction_write_object_stream`, which writes
into a pack (`odb/source-files.c`, `pack-write.c`) instead of a loose object.

**Components:** `lockfile`, `tempfile`, `pathspec`, `preload-index`,
`read-cache`, `statinfo`, `name-hash`, `mem-pool`, `cache-tree`,
`split-index`, `submodule`, `dir`, `wildmatch`, `ewah`, `diff-lib`,
`object-file`, `convert`, `attr`, `sub-process`, `pkt-line`, `run-command`,
`odb`, `odb/source-loose`, `odb/transaction`, `hash`, `git-zlib`, `csum-file`,
`hook`.

## `git reset -- <pathspec>`

Give the matching entries of the index what the last commit has, without
touching the files. `ink unstage` does this; see `plan/stage.md`.

```text
cmd_reset                                       [bin] builtin/reset.c        ported (only with pathspecs, only `HEAD`)
├─ parse_args → parse_pathspec                  [bin] → pathspec.c           ported
│  └─ verify_filename, verify_non_filename      setup.c                      not needed (`ink unstage` takes no tree)
├─ repo_get_oid("HEAD")                         object-name.c → refs.c       ported (`refs::resolve_ref`)
├─ repo_get_oid_treeish, repo_parse_tree_indirect object-name.c, tree.c      ported (`Names::peel`; `ink` reads the commit)
├─ repo_read_index, repo_hold_locked_index      (as in git add)              ported
├─ read_from_tree                               [bin]                        ported (`stage::reset_to_tree`)
│  ├─ pathspec_needs_expanded_index             pathspec.c → sparse-index.c  refused (sparse index)
│  ├─ do_diff_cache → diff_cache                diff-lib.c                   not needed (the tree's files are compared with the index)
│  │  └─ unpack_trees(1, tree, oneway_diff)     unpack-trees.c               not needed (as above)
│  │     └─ tree_entry_interesting              tree-walk.c                  ported (`Pathspec::matches_entry`)
│  ├─ diffcore_std, diff_flush                  diff.c                       not needed (nothing is queued)
│  └─ update_index_from_diff                    [bin]                        ported (without sparse checkouts)
│     ├─ remove_file_from_index                 read-cache.c                 ported
│     └─ make_cache_entry, add_index_entry      read-cache.c                 ported
├─ refresh_index                                read-cache.c                 ported (prints "Unstaged changes after reset:")
│  └─ refresh_cache_ent → ie_match_stat         read-cache.c, statinfo.c     ported
└─ write_locked_index                           (as in git add)              ported
```

Without pathspecs, `git reset` also moves the branch (`reset_refs`), writes
`ORIG_HEAD`, and gives up a merge (`remove_branch_state`). None of that is
ported.

**Components:** the `git add` index components, plus `pathspec`,
`object-name`, `refs`, `tree`, `tree-walk`, `diff-lib`, `unpack-trees`, `diff`.

## `git commit -m <msg>`

Turn the index into trees, write a commit object over them, and move the
current branch to it.

```text
cmd_commit                                      [bin] builtin/commit.c
├─ status_init_config → determine_whence        [bin] → sequencer.c, path.c  refused (`commit::unfinished_operation`)
├─ repo_get_oid("HEAD")                         object-name.c → refs.c       ported
│  └─ refs_resolve_ref_unsafe                   refs.c → refs/files-backend.c, refs/packed-backend.c  ported
├─ lookup_commit_or_die, repo_parse_commit      commit.c, object.c           ported (`commit_reach::read_commit`)
│  └─ odb_read_object                           odb.c → odb/source-loose.c or packfile.c  ported
│     ├─ git_inflate                            git-zlib.c                   ported
│     └─ patch_delta  (packed, deltified)       patch-delta.c                ported
├─ read_commit_message  (--amend)               [bin] → pretty.c             partly (`commit::Replaced`; no `iconv`)
├─ prepare_index                                [bin]                        ported (without paths and `-a`)
│  ├─ repo_hold_locked_index, repo_read_index   (as in git add)              ported
│  ├─ refresh_index                             read-cache.c                 ported
│  ├─ cache_tree_update                         cache-tree.c                 ported
│  │  ├─ verify_cache  (no unmerged entries)                                 ported
│  │  └─ update_one  (recursive, per directory)                              ported
│  │     └─ odb_write_object_ext(OBJ_TREE)      odb.c                        ported (as in git add)
│  └─ write_locked_index                        read-cache.c                 ported (and `ink` runs post-index-change)
├─ prepare_to_commit                            [bin]                        partly (messages of `-m`, `-F` and the editor)
│  ├─ determine_author_info → fmt_ident         ident.c, date.c              ported
│  ├─ run_commit_hook("pre-commit")             hook.c → run-command.c       ported
│  ├─ strbuf_stripspace                         strbuf.c                     ported
│  ├─ git_committer_info                        ident.c                      ported
│  ├─ run_status  (shown in the editor)         wt-status.c
│  ├─ index_differs_from  (is it empty?)        diff-lib.c                   not needed (the IDs of the two trees are compared)
│  ├─ run_commit_hook("prepare-commit-msg")                                  ported
│  ├─ launch_editor  (no -m)                    editor.c → run-command.c     ported (`ink`, `std::process`)
│  └─ run_commit_hook("commit-msg")                                          ported
├─ commit_list_insert(current_head)             commit.c                     not needed (parents are a `Vec`)
├─ cleanup_message, message_is_empty            sequencer.c → strbuf.c       ported (`commit::Cleanup`)
├─ read_commit_extra_headers  (--amend)         commit.c                     ported (`commit::Replaced`)
├─ append_merge_tag_headers                     commit.c                     not needed (merges are refused)
├─ commit_tree_extended                         commit.c                     ported (`NewCommit::write_to_head`)
│  ├─ write_commit_tree                         (tree, parent, author, committer, message)  ported
│  ├─ sign_buffer  (-S only)                    gpg-interface.c              refused
│  ├─ ensure_utf8                               commit.c                     ported
│  └─ odb_write_object_ext(OBJ_COMMIT)          odb.c                        ported (as in git add)
├─ update_head_with_reflog                      sequencer.c                  ported (`NewCommit::write_to_head`)
│  ├─ ref_transaction_begin                     refs.c                       ported
│  ├─ ref_transaction_update("HEAD", new, old)                               ported
│  └─ ref_transaction_commit                    refs.c                       ported
│     ├─ run_transaction_hook("reference-transaction") refs.c → hook.c       ported (`Repository::with_hooks`)
│     ├─ files_transaction_prepare              refs/files-backend.c         ported
│     │  ├─ split_head_update / split_symref_update  (HEAD → refs/heads/<branch>)  ported
│     │  └─ lock_ref_for_update → lock_raw_ref  lockfile.c                   ported
│     │     └─ write_ref_to_lockfile                                         ported
│     └─ files_transaction_finish                                            ported
│        ├─ files_log_ref_write → log_ref_write_fd    (logs/HEAD, logs/refs/heads/<b>)  ported
│        └─ commit_ref → commit_lock_file       lockfile.c                   ported
├─ sequencer_post_commit_cleanup                sequencer.c                  not needed (refused if there is anything to clean up)
├─ unlink(MERGE_HEAD, MERGE_MSG, SQUASH_MSG, …) path.c                       not needed (as above)
├─ commit_index_files                           [bin]                        not needed (prepare_index has written the index)
├─ repo_rerere                                  rerere.c
├─ run_auto_maintenance                         run-command.c                (spawns git maintenance)
├─ run_commit_hook("post-commit")               hook.c                       ported
├─ commit_post_rewrite  (--amend)               sequencer.c                  partly (the hook; refused if there are notes to copy)
└─ print_commit_summary                         sequencer.c → log-tree.c, diff.c  partly (no statistics)
```

`rerere` records nothing and maintenance does not start, without an error,
since neither changes the commit.

`ink` looks for `commit.gpgSign` and for hooks that are badly configured before
it changes anything, so a refused commit leaves the index as it was. A commit
that a hook stops has refreshed the index already, as in git. The index is unlocked before the
editor opens, as in git.

**Components:** everything `git add` reads with, plus `object-name`,
`refs`, `refs/files-backend`, `refs/packed-backend`, `commit`, `object`,
`packfile`, `patch-delta`, `cache-tree`, `ident`, `date`, `hook`,
`run-command`, `editor`, `strbuf`, `utf8`, `gpg-interface`, `sequencer`,
`wt-status`, `rerere`, `path`, and for the summary line `log-tree`, `diff`,
`diffcore-*`, `xdiff`.

## `git switch <branch>`

Two-way merge from the current tree to the target tree, update the work
tree and index to match, then point `HEAD` at the branch.

```text
cmd_switch → checkout_main                      [bin] builtin/checkout.c
├─ parse_branchname_arg                         [bin]
│  └─ repo_get_oid_mb                           object-name.c → refs.c       ported
├─ setup_new_branch_info_and_source_tree                                     ported
│  ├─ lookup_commit_reference_gently            commit.c                     ported (`Names::peel`)
│  └─ repo_parse_tree_indirect                  tree.c → odb.c               ported (`object::parse_tree`)
├─ unique_tracking_name  (--guess)              [bin] checkout.c → remote.c  ported (`Tracking::stored_refs`)
├─ die_if_some_operation_in_progress            [bin] → wt-status.c          ported (`branch::Operation`)
├─ die_if_switching_to_a_branch_in_use          [bin] → branch.c, worktree.c ported (`branch::worktree_using`)
└─ checkout_branch → switch_branches            [bin]                        ported
   ├─ refs_resolve_refdup("HEAD")               refs.c                       ported
   ├─ merge_working_tree                        [bin]                        ported
   │  ├─ repo_hold_locked_index                 lockfile.c                   ported
   │  ├─ repo_read_index_preload                (as in git add)              ported
   │  ├─ refresh_index                          read-cache.c                 ported
   │  ├─ init_tree_desc  (old and new tree)     tree-walk.c                  ported (`object::parse_tree`)
   │  ├─ unpack_trees(2, trees, twoway_merge)   unpack-trees.c               ported (`TreeSwitch::apply`)
   │  │  ├─ traverse_trees                      tree-walk.c                  not needed (maps from paths to entries)
   │  │  │  └─ unpack_callback (per path)       unpack-trees.c               not needed (as above)
   │  │  │     ├─ twoway_merge                  unpack-trees.c               ported
   │  │  │     │  ├─ verify_uptodate            (local edits block it)       ported
   │  │  │     │  ├─ verify_absent              → dir.c                      ported (untracked files block it)
   │  │  │     │  └─ merged_entry, deleted_entry                             ported
   │  │  │     └─ traverse_trees_recursive      (into subdirectories)        not needed (as above)
   │  │  └─ check_updates                       unpack-trees.c               ported
   │  │     ├─ unlink_entry  (CE_REMOVE)        entry.c                      ported
   │  │     └─ checkout_entry  (CE_UPDATE)      entry.c                      ported (no parallel-checkout.c)
   │  │        └─ write_entry                                                ported
   │  │           ├─ odb_read_object (blob)     odb.c                        ported
   │  │           ├─ convert_to_working_tree    convert.c, attr.c            partly (no `ident`, no encodings)
   │  │           └─ create_file, fill_stat_cache_info  entry.c, statinfo.c  ported
   │  ├─ cache_tree_update                      cache-tree.c                 ported
   │  ├─ write_locked_index                     read-cache.c                 ported (as in git add)
   │  ├─ run_hooks("post-index-change")         hook.c                       ported
   │  └─ show_local_changes                     diff-lib.c → diff.c          ported (`checkout::local_changes`)
   ├─ orphaned_commit_warning  (detached only)  revision.c                   ported (`only_reachable_from`)
   ├─ update_refs_for_switch                    [bin]                        ported
   │  ├─ create_branch  (-c only)               branch.c → refs.c            ported
   │  │  └─ setup_tracking                      branch.c → config.c          ported (`branch::Upstream`; no inherit)
   │  ├─ refs_update_symref("HEAD", …)          refs.c                       ported (HEAD.lock, logs/HEAD)
   │  └─ remove_branch_state                    branch.c → path.c            ported
   ├─ report_tracking                           remote.c                     ported
   └─ run_hooks("post-checkout")                hook.c                       ported
```

If the two-way merge fails because of local edits and `--merge` was given,
`merge_working_tree` instead runs a three-way `merge_ort_nonrecursive`
(`merge-ort.c`, which uses `xdiff`'s `xmerge`).

**Components:** the `git add` index components, plus `object-name`,
`refs`, `refs/files-backend`, `commit`, `tree`, `tree-walk`,
`unpack-trees`, `entry`, `parallel-checkout`, `convert`, `attr`,
`diff-lib`, `diff`, `revision`, `branch`, `remote`, `hook`; with `--merge`
also `merge-ort` and `xdiff` (ported).

## `git clone <url> [dir]`

Make an empty repository, ask the remote for its refs, fetch one pack with
everything, index it, write the remote-tracking refs, then check out
`HEAD`.

```text
cmd_clone                                       [bin] builtin/clone.c
├─ git_url_basename  (pick dir)                 dir.c
├─ init_db  (via setup)                         setup.c
│  ├─ create_default_files                      setup.c
│  │  └─ copy_templates                         setup.c, copy.c
│  ├─ initialize_repository_version             setup.c → config.c
│  └─ refs_create_refdir_stubs                  refs.c
├─ repo_config_set  (remote.origin.url, .fetch) config.c
├─ remote_get("origin")                         remote.c                     partly (`tracking`: names and refspecs)
├─ transport_get                                transport.c
│  ├─ file:// or path    → native transport (git_connect spawns upload-pack locally)
│  ├─ ssh:// or git://   → native transport over connect.c
│  └─ http(s)://         → transport_helper_init  transport-helper.c   → remote-curl   [Python]
├─ transport_get_remote_refs                    transport.c
│  └─ get_refs_via_connect → handshake
│     ├─ connect_setup → git_connect            connect.c, run-command.c
│     ├─ discover_version                       connect.c → pkt-line.c       partly (reading and writing packets, for filters)
│     └─ get_remote_refs  (protocol v2 ls-refs) connect.c, pkt-line.c
├─ initialize_repository_version(hash_algo)     setup.c   (hash from the server)
├─ create_reference_database                    setup.c → refs.c
├─ wanted_peer_refs → guess_remote_head         remote.c, refspec.c
├─ transport_fetch_refs                         transport.c
│  └─ fetch_refs_via_pack → fetch_pack          fetch-pack.c
│     └─ do_fetch_pack_v2
│        ├─ mark_complete_and_common_ref, everything_local
│        ├─ fetch_negotiator_init               fetch-negotiator.c, negotiator/*.c
│        ├─ send_fetch_request                  fetch-pack.c → pkt-line.c
│        └─ get_pack
│           ├─ sideband_demux → recv_sideband   sideband.c (async thread)
│           └─ start_command("index-pack --stdin --fix-thin")   run-command.c
│              └─ cmd_index_pack                [bin] builtin/index-pack.c
│                 ├─ parse_pack_objects
│                 │  └─ unpack_raw_entry → unpack_entry_data
│                 │     ├─ git_inflate          git-zlib.c                   ported
│                 │     └─ hash_object_file     object-file.c, hash.c        ported (hash crates)
│                 ├─ resolve_deltas  (threaded)
│                 │  └─ patch_delta             patch-delta.c                ported
│                 ├─ conclude_pack, fix_unresolved_deltas
│                 ├─ write_idx_file             pack-write.c                 (pack-<hash>.idx)
│                 ├─ write_rev_file             pack-write.c                 (.rev)
│                 └─ finalize_object_file       object-file.c                ported (move into objects/pack/)
├─ update_remote_refs                           [bin]
│  ├─ check_connected                           connected.c                  (spawns rev-list unless self-contained)
│  ├─ write_remote_refs                         refs.c
│  │  └─ ref_transaction_create (per ref) → ref_transaction_commit           partly (as loose refs)
│  │     └─ packed refs, initial transaction    refs/files-backend.c → refs/packed-backend.c
│  ├─ write_followtags                          refs.c
│  └─ refs_update_symref(refs/remotes/origin/HEAD)                           ported
├─ update_head                                  [bin]
│  ├─ refs_update_symref("HEAD", refs/heads/<b>)                             ported
│  ├─ refs_update_ref(refs/heads/<b>)                                        ported
│  └─ install_branch_config                     branch.c → config.c          ported (`Upstream::save`)
├─ transport_disconnect                         transport.c
└─ checkout                                     [bin]
   ├─ repo_hold_locked_index                    lockfile.c                   ported
   ├─ repo_parse_tree_indirect                  tree.c → odb.c → packfile.c  ported (as in git switch)
   ├─ unpack_trees(1, tree, oneway_merge)       unpack-trees.c               ported (`LocalChanges::Discard`)
   │  └─ check_updates → checkout_entry         entry.c                      ported (as in git switch)
   ├─ write_locked_index                        read-cache.c                 ported
   └─ run_hooks("post-checkout")                hook.c                       partly (`Hooks::run`; only `ink switch` calls it)
```

A local clone (`git clone /path`) skips the transport: `clone_local`
hardlinks or copies `objects/` with `copy_or_link_directory` (`dir-iterator.c`,
`copy.c`) and then goes on from `update_remote_refs`.

**Components:** `setup`, `copy`, `config`, `remote`, `refspec`,
`transport`, `transport-helper`, `connect`, `pkt-line`, `sideband`,
`fetch-pack`, `fetch-negotiator`, `negotiator/*`, `run-command`,
`pack-write`, `packfile`, `object-file`, `connected`, `refs`,
`refs/files-backend`, `refs/packed-backend`, `branch`, plus all of the
`git switch` checkout components.

## `git cat-file -p <object>`

Resolve a name to an object ID, find the object loose or in a pack, and
print it. This is the full object read path; the commands above and below
that say "`odb_read_object`" go through the same tree.

```text
cmd_cat_file → cat_one_file                     [bin] builtin/cat-file.c
├─ get_oid_with_context                         object-name.c                ported
│  └─ get_oid_with_context_1                                                 ported
│     ├─ "<rev>:<path>" → get_tree_entry        tree-walk.c                  ported (walks trees by path)
│     └─ get_oid_1                                                           ported
│        ├─ peel_onion  ("^{tree}", "^{}")      object-name.c → object.c, tag.c  ported
│        ├─ get_parent / get_nth_ancestor  ("^", "~")   commit.c             ported
│        └─ get_oid_basic                                                    ported
│           ├─ get_oid_hex  (full hex)          hex.c → hex-ll.c             ported
│           ├─ repo_dwim_ref  (ref_rev_parse_rules)  refs.c                  ported
│           └─ get_short_oid  (abbreviated hex) object-name.c                ported
│              └─ odb_for_each_object_ext(prefix) odb.c                      ported (`ObjectStore::find_prefix`)
│                 └─ bsearch_pack / midx lookup packfile.c, midx.c           ported (no midx)
├─ odb_read_object_info  (-t, -s, and to pick a printer)   odb.c             partly (`object_type`; sizes need the whole object)
└─ odb_read_object                              odb.c                        ported
   └─ odb_read_object_info_extended                                          ported
      ├─ lookup_replace_object                  replace-object.c             (refs/replace/*)
      ├─ inmemory_objects lookup                odb/source-inmemory.c
      └─ odb_source_read_object_info            odb/source.c → odb/source-files.c  ported
         ├─ packed first                        odb/source-packed.c          ported
         │  ├─ find_pack_entry                                               ported
         │  │  ├─ midx_fill_entry               midx.c                       (multi-pack-index)
         │  │  └─ find_pack_entry_one → bsearch_pack   packfile.c            ported (.idx fan-out + binary search)
         │  └─ packed_object_info → unpack_entry       packfile.c            ported
         │     ├─ use_pack  (mmap window)       packfile.c                   ported (maps the whole pack)
         │     ├─ unpack_object_header_buffer   packfile.c                   ported (type + varint size)
         │     ├─ get_delta_base  (OFS / REF)   packfile.c                   ported
         │     ├─ get_delta_base_cache_entry    packfile.c                   (hit: skip the base chain)
         │     ├─ unpack_compressed_entry → git_inflate   git-zlib.c         ported
         │     ├─ patch_delta  (per link in the chain)    patch-delta.c      ported
         │     └─ add_delta_base_cache
         └─ then loose                          odb/source-loose.c           ported
            └─ read_object_info_from_path                                    ported
               ├─ map_fd (objects/xx/…)         object-file.c                ported (read into memory)
               ├─ unpack_loose_header → git_inflate      git-zlib.c          ported
               ├─ parse_loose_header  ("<type> <len>\0")                     ported
               └─ unpack_loose_rest                                          ported
pretty printing (-p):
├─ blob   → stream_blob → odb_stream_blob_to_fd odb/streaming.c → write-or-die.c
├─ tree   → cmd_ls_tree                         [bin] (see git ls-tree)
└─ commit / tag → odb_read_object, raw buffer   (mailmap rewrite with --use-mailmap)
```

If neither source has the object and the repository is a partial clone,
`odb_read_object_info_extended` calls `promisor_remote_get_direct`
(`promisor-remote.c`), which fetches it and retries. `--batch` reads names
from stdin and runs the same read per line; `--batch-all-objects` walks
every object with `odb_for_each_object_ext`. Note that `-p` on a tree
calls `cmd_ls_tree` itself, so a library `cat-file` needs the `ls-tree`
formatter too.

**Components:** `object-name`, `hex`, `hex-ll`, `refs`, `tree-walk`,
`object`, `tag`, `commit`, `odb`, `odb/source`, `odb/source-files`,
`odb/source-packed`, `odb/source-loose`, `odb/source-inmemory`,
`odb/streaming`, `replace-object`, `packfile`, `midx`, `object-file`,
`git-zlib`, `patch-delta`, `promisor-remote`, `write-or-die`.

## `git unpack-objects < pack`

Read a pack stream on stdin and explode it into loose objects. `fetch-pack`
runs this instead of `index-pack` when the pack has fewer objects than
`fetch.unpackLimit` (default 100), so small fetches land here. `clone`
always uses `index-pack`.

```text
cmd_unpack_objects                              [bin] builtin/unpack-objects.c
├─ fsck_options_init  (--strict only)           fsck.c
├─ git_hash_init  (running pack checksum)       hash.c                       ported (hash crates)
├─ unpack_all
│  ├─ fill / use  (stdin buffer, hashed as consumed)
│  ├─ pack_version_ok  (PACK header)            pack.h                       ported (in `odb/pack.rs`, for packs with an index)
│  ├─ odb_transaction_begin                     odb/transaction.c            not needed (as in git add)
│  ├─ unpack_one  (per object)
│  │  ├─ type + size varint                     (inline, same format as unpack_object_header)  partly (varint ported)
│  │  ├─ blob over bigFileThreshold → stream_blob
│  │  │  └─ git_inflate → odb_write_object_stream    git-zlib.c, odb.c       zlib ported
│  │  ├─ commit / tree / tag / blob → unpack_non_delta_entry
│  │  │  └─ get_data → git_inflate              git-zlib.c                   ported
│  │  │     └─ write_object                                                  ported
│  │  │        ├─ odb_write_object              odb.c → odb/source-loose.c   ported (as in git add)
│  │  │        └─ --strict: parse_object_buffer, keep buffer for fsck        object.c
│  │  └─ OFS_DELTA / REF_DELTA → unpack_delta_entry
│  │     ├─ base in this pack, not yet written → add_delta_to_list  (deferred)
│  │     ├─ base already stored → odb_has_object, odb_read_object   odb.c (cat-file read path)  ported
│  │     └─ resolve_delta
│  │        ├─ patch_delta                      patch-delta.c                ported
│  │        └─ write_object → added_object      (resolves deferred deltas on this base)
│  └─ odb_transaction_commit                    odb/transaction.c            not needed (as in git add)
├─ git_hash_final_oid, compare trailing pack hash                            partly (hash crates)
└─ --strict: write_rest → check_object → fsck_object, write_cached_object   fsck.c, odb.c
           fsck_finish                          fsck.c
```

**Components:** `fsck`, `hash`, `git-zlib`, `patch-delta`, `object`,
`odb`, `odb/source-loose`, `odb/transaction`, `object-file`, and the
`cat-file` read path for thin-pack bases.

## `git hash-object -w <file>`

Hash a file as an object of the given type (default blob) and store it.
The same core as `git add`, without the index.

```text
cmd_hash_object                                 [bin] builtin/hash-object.c
├─ setup_git_directory  (-w needs a repo)       setup.c                      ported
├─ prefix_filename                              abspath.c                    not needed (the caller joins `Discovered::prefix`)
└─ hash_object → hash_fd  (--stdin-paths: per line, strbuf_getline)
   └─ index_fd(INDEX_WRITE_OBJECT | INDEX_FORMAT_CHECK)   object-file.c      partly (blobs only)
      ├─ filtered  → index_stream_convert_blob  convert.c                    not needed (as in git add)
      ├─ not a regular file (stdin pipe) → index_pipe                        partly (`write_object`, without conversion)
      ├─ small or converted → index_core → index_mem                         partly (as in git add)
      │  ├─ convert_to_git  (unless --no-filters)        convert.c, attr.c   partly (without `ident` and encodings)
      │  ├─ INDEX_FORMAT_CHECK  (non-blob, unless --literally)
      │  │  └─ fsck_buffer                      fsck.c                       (verify tree/commit/tag syntax)
      │  └─ odb_write_object_ext                odb.c                        ported (as in git add)
      │     ├─ hash_object_file                 object-file.c, hash.c        ported (hash crates)
      │     ├─ odb_freshen_object                                            ported
      │     └─ odb_source_loose_write_object → git_deflate → finalize_object_file  ported
      └─ large blob → odb_transaction_write_object_stream   odb/transaction.c (into a pack)
```

Without `-w` the same calls run with `INDEX_WRITE_OBJECT` clear: `index_mem`
stops at `hash_object_file` and nothing is written.

**Components:** `setup`, `abspath`, `object-file`, `convert`, `attr`,
`fsck`, `odb`, `odb/source-loose`, `odb/transaction`, `hash`, `git-zlib`.

## `git ls-tree <tree-ish> [path…]`

Resolve a tree, walk its entries, and print the ones that match.

```text
cmd_ls_tree                                     [bin] builtin/ls-tree.c
├─ repo_get_oid_with_flags                      object-name.c                ported (as in git cat-file)
├─ parse_pathspec                               pathspec.c                   ported
├─ repo_parse_tree_indirect                     tree.c                       ported (`Names::peel`)
│  └─ parse_object → peel commit to its tree    object.c → odb.c             ported (cat-file read path)
│     └─ check_object_signature                 object-file.c, hash.c        partly (rehash and compare)
└─ read_tree → read_tree_at  (recursive with -r)      tree.c                 partly (private, in `stage::reset_to_tree`)
   ├─ repo_parse_tree → odb_read_object         tree.c → odb.c               ported
   ├─ init_tree_desc → decode_tree_entry        tree-walk.c                  ported (`object::parse_tree`)
   ├─ tree_entry  (next entry)                  tree-walk.c                  not needed (`parse_tree` returns all entries)
   ├─ tree_entry_interesting  (pathspec match)  tree-walk.c → dir.c, wildmatch.c   ported (`Pathspec::matches`)
   └─ show_tree_default / _long / _name_only / _fmt    [bin]
      ├─ repo_find_unique_abbrev                object-name.c                ported (--abbrev)
      ├─ odb_read_object_info  (-l: blob size)  odb.c                        partly (needs the whole object)
      └─ write_name_quoted_relative / quote_c_style    quote.c
```

**Components:** `object-name`, `pathspec`, `tree`, `tree-walk`, `object`,
`odb` and the `cat-file` read path, `object-file`, `hash`, `dir`,
`wildmatch`, `quote`.

## `git mktag < tag-text`

Check a tag object's text on stdin and store it.

```text
cmd_mktag                                       [bin] builtin/mktag.c
├─ strbuf_read(stdin)                           strbuf.c                     not needed (`std::io::Read`)
├─ repo_config(git_fsck_config)                 config.c, fsck.c             partly (reading, not the severities)
├─ fsck_tag_standalone                          fsck.c
│  ├─ verify_headers  (NUL bytes, final newline)
│  ├─ "object " → parse_oid_hex_algop           hex.c                        ported
│  ├─ "type "   → type_from_string_gently       object.c                     ported
│  ├─ "tag "    → check_refname_format          refs.c                       ported (as a refs/tags/ name)
│  └─ "tagger " → fsck_ident                    fsck.c                       (name <email> time tz)
├─ verify_object_in_tag
│  ├─ odb_read_object (tagged object)           odb.c                        ported (cat-file read path)
│  └─ check_object_signature  (type matches, hash matches)   object-file.c, hash.c  partly (hash_object, then compare)
└─ odb_write_object(OBJ_TAG)                    odb.c → odb/source-loose.c   ported (as in git add)
```

`git mktag` only writes the object. Pointing `refs/tags/<name>` at it is a
separate `git update-ref`.

**Components:** `strbuf`, `config`, `fsck`, `hex`, `object`, `refs`
(`check_refname_format` only), `odb` and the `cat-file` read path,
`object-file`, `hash`, `odb/source-loose`, `git-zlib`.

## `git show-ref [pattern…]`

List refs with their object IDs. This is the ref read path, as
`cat-file` is the object read path.

```text
cmd_show_ref → cmd_show_ref__patterns           [bin] builtin/show-ref.c
├─ refs_head_ref  (--head)                      refs.c                       ported
│  └─ refs_resolve_ref_unsafe("HEAD")           refs.c                       ported
│     └─ refs_read_raw_ref → files_read_raw_ref refs/files-backend.c         ported
│        ├─ read .git/HEAD                      ("ref: refs/heads/…" → follow, up to 5 levels)  ported
│        └─ fall back to packed refs → packed_read_raw_ref   refs/packed-backend.c  ported
├─ refs_for_each_ref  (or _ext with a prefix for --branches, --tags)   refs.c  ported
│  └─ refs_ref_iterator_begin → files_ref_iterator_begin   refs/files-backend.c  ported
│     ├─ loose: cache_ref_iterator_begin(get_loose_ref_cache)  refs/ref-cache.c  ported
│     │  └─ loose_fill_ref_dir  (readdir refs/…, lazily per directory)       ported
│     │     └─ loose_fill_ref_dir_regular_file → read oid or symref          ported
│     ├─ packed: packed_ref_iterator_begin      refs/packed-backend.c        ported
│     │  └─ get_snapshot → create_snapshot                                   ported
│     │     ├─ load_contents  (mmap packed-refs) refs/packed-backend.c       ported (read into memory)
│     │     ├─ sort_snapshot  (if not "sorted" in the header)                ported
│     │     └─ find_reference_location  (binary search to the prefix)        ported
│     └─ overlay_ref_iterator_begin  (loose wins over packed)   refs/iterator.c  ported
│  └─ do_for_each_ref_iterator → show_ref  (per ref)            refs.c, [bin]  not needed (`list_refs` returns all refs)
│     ├─ pattern match on the refname tail      [bin]
│     └─ show_one
│        ├─ odb_has_object  (skip refs to missing objects)    odb.c          ported
│        ├─ repo_find_unique_abbrev  (--abbrev) object-name.c                ported
│        └─ --dereference: reference_get_peeled_oid           refs.c         ported (`Ref::peeled`, else `Names::peel`)
│           ├─ peeled value from packed-refs, if recorded     refs/packed-backend.c  ported
│           └─ else peel_object → parse_object, deref_tag     object.c, tag.c  ported (cat-file read path)
```

`--verify <ref>` skips the iterator and calls `refs_read_ref` (the
`refs_resolve_ref_unsafe` branch above) for each name. `--exists` does the
same without printing. With `extensions.refStorage = reftable` the iterator
is `reftable-backend.c` over `reftable/` instead of the files and packed
backends.

**Components:** `refs`, `refs/files-backend`, `refs/packed-backend`,
`refs/ref-cache`, `refs/iterator`, `odb`, `object-name`, `object`, `tag`;
for reftable repositories `refs/reftable-backend` and `reftable/*`.

## `git update-ref <ref> <new> [<old>]`

Move one ref, with an optional compare-and-swap on its old value. This is
the ref write path; `git commit` reaches the same transaction through
`update_head_with_reflog`.

```text
cmd_update_ref                                  [bin] builtin/update-ref.c
├─ repo_get_oid_with_flags(new), (old)          object-name.c                ported (as in git cat-file)
├─ -d → refs_delete_ref                         refs.c                       ported (transaction with a delete update)
├─ --stdin → update_refs_stdin                  [bin]                        partly (one call per transaction)
│  └─ parse_cmd_update / _create / _delete / _verify / _symref-* (per line)
│     └─ ref_transaction_update                 (one transaction for all lines; start/prepare/commit verbs)
└─ refs_update_ref                              refs.c                       ported
   ├─ ref_store_transaction_begin               refs.c                       ported
   ├─ ref_transaction_update                    refs.c                       ported
   │  ├─ check_refname_format / refname_is_safe refs.c                       ported
   │  ├─ parse_object(new)  (must exist)        object.c → odb.c             ported (without parsing it)
   │  │  └─ refuse a non-commit under refs/heads/                            ported
   │  ├─ OBJ_TAG → peel_object                  object.c, tag.c              not needed (loose refs do not store it)
   │  └─ ref_transaction_add_update                                          ported
   └─ ref_transaction_commit                    refs.c                       ported
      ├─ ref_transaction_prepare → files_transaction_prepare   refs/files-backend.c  ported
      │  ├─ split_head_update / split_symref_update   (when <ref> is HEAD or a symref)  ported
      │  └─ lock_ref_for_update                                              ported
      │     ├─ lock_raw_ref  (<ref>.lock)       lockfile.c, tempfile.c       ported
      │     ├─ read current value, check <old>  files_read_raw_ref → packed fallback  ported
      │     └─ write_ref_to_lockfile  (hex oid + "\n")                       ported
      └─ files_transaction_finish                                            ported
         ├─ files_log_ref_write → log_ref_write_fd    (logs/<ref>, committer ident)   ident.c, date.c  ported
         ├─ commit_ref → commit_lock_file       lockfile.c                   ported
         └─ deletes: packed-refs transaction    refs/packed-backend.c        ported (rewrite packed-refs without the ref)
```

`--no-deref` writes the symref itself instead of the ref it points to.
`--create-reflog` makes the log even where `core.logAllRefUpdates` would
not.

**Components:** `object-name`, `refs`, `refs/files-backend`,
`refs/packed-backend`, `lockfile`, `tempfile`, `object`, `tag`, `odb` and
the `cat-file` read path, `ident`, `date`.

## What this says about the port

- **The index is the shared core.** `read-cache`, `cache-tree`, `lockfile`,
  and `csum-file` sit under all five porcelain commands. They and `odb`
  (`odb_read_object`, `odb_write_object_ext`) were the first slice to
  finish. `inkwell::repository` joins them with the ref store,
  `inkwell::refs`, and `plan/repository.md` lists what each still lacks.
- **The ported leaves are the hot paths.** `git-zlib`, `patch-delta`, the
  hash crates, `wildmatch`, `ewah`, and `xdiff` are where the commands
  above spend their bytes: every object read inflates and may apply a
  delta, and every object write hashes and deflates.
- **`clone` depends on two CLI programs.** `fetch-pack` runs `index-pack`
  as a child process, and `check_connected` runs `rev-list`. Both are in
  `builtin/`, which the plan excludes. Their bodies (`parse_pack_objects`,
  `resolve_deltas`, the object walk) need library equivalents, or the Rust
  side calls the C `git` binary until they exist. libgit2 already has the
  library form: `src/libgit2/indexer.c` for index-pack and
  `src/libgit2/revwalk.c` for the walk.
- **HTTP clone crosses into Python.** For `https://` URLs `transport_get`
  starts `git-remote-https` (`remote-curl.c`) through `transport-helper`.
  That is the web stack in `graphs/webserver.dot`; the pack stream it
  returns still goes through `fetch-pack`, `sideband`, and `index-pack`.
- **The plumbing commands split the work into three paths.** The object
  read path (`cat-file`) runs `object-name` → `odb` → `packfile` /
  `odb/source-loose`. The object write path (`hash-object -w`, `mktag`)
  runs `object-file` → `odb` → `odb/source-loose`. The ref paths are
  `refs/files-backend` + `refs/packed-backend`, through the iterator
  (`show-ref`) or the transaction (`update-ref`). `ls-tree` and
  `unpack-objects` only add `tree-walk` and pack-stream parsing on top.
  With these paths in Rust, every porcelain command above is CLI glue plus
  the index, `unpack-trees`, and the transport.
- **Plumbing makes a cheap test harness.** Each of these commands reads
  stdin or argv and writes stdout or one file, so its output can be
  compared byte for byte with C git, like the existing `tests/*.rs` probes.
- **`run-command` need not be ported.** Filters (`inkwell::filter`) and the
  editor (`ink`) start programs with `std::process::Command`, and so do hooks
  (`inkwell::hook`). What git adds to that is small: `sh -c`, the variables that
  a child should not get, and ignoring signals while an editor runs.
- **Much of `git add` and `git reset` is a detour in C.** They go through
  `struct rev_info`, the diff queue and callbacks to visit changed files.
  `stage::changed_files` and `stage::reset_to_tree` compare directly, so neither
  `revision` nor `diff` is needed for staging and committing. Only the
  statistics in the summary need `diff`.

## Departures from git so far

These hold across the port. Differences in one component are on its page.

| Git | Here | Why |
|---|---|---|
| `die()`, `BUG()`, `error()` and `warning()` on stderr | errors are returned, and nothing is printed | a library must not end or write to its caller's process |
| `the_repository` and other globals, the environment | traits (`ObjectStore`, `RefStore`, `IndexRepository`, `LockRepository`) and settings passed in | several repositories in one process, and components can be ported and tested one at a time |
| Unported C called through FFI, as `plan/plan.md` first proposed | left out, or `Unsupported` where leaving it out would give a wrong result | no C is linked; the C code is only used by tests |
| `atexit` and signal handlers, `free` functions | ownership and `Drop` | cleanup follows scope; signals are still open (`plan/lockfile.md`) |
| Blocking I/O and threads | one source for blocking and `async` builds (`maybe-async`) | servers and Python callers |
| Custom containers | the standard library | `plan/plan.md` |
| `struct child_process`, `run_command` | `std::process::Command` | the standard library has it |
| Settings in globals, filled by callbacks | a `Config` value, and types with `from_config` | `plan/config.md` |
| Changing to the top of the work tree | absolute paths, and the prefix as a value | the current directory belongs to the whole process; `plan/setup.md` |
| Signing and other steps of a command that are not ported | `ink` fails before it changes anything, unless an option says to go without | the result would silently differ from git's |
| Hooks run wherever refs or the index change | `ink` runs them; the library only if it is given `Hooks` | a library must not start programs unasked (`plan/hook.md`) |
| An object that is not found while a pack is unreadable is missing | an error | `plan/odb.md` |

Decided, for these and later components:

- **Refs have a trait**, `RefStore`, as objects have `ObjectStore`.
  `FileRefStore` is its first implementation. See `plan/refs.md`.
- **Stores written in Python stay possible.** Rust cannot call one yet, and
  whether to build it is not decided. New interfaces must not rule it out; see
  "Stores written in Python" in `plan/odb.md`.
- **Parsed objects are owned values**, and each history walk has its own table
  of commits and marks, instead of git's table per repository. See
  `docs/departures/caching.md`.
- **Files are converted as in git, including filters**, so that Git LFS works.
  A file whose filter is not configured is refused, where git would store it
  unchanged. See `plan/convert.md`.

## libgit2 equivalents

libgit2 has no `cmd_*` layer: the closest calls are public API functions
that do the same work.

| Command | libgit2 |
|---|---|
| finding the repository | `git_repository_open_ext`, `git_repository_config` |
| `git add` | `git_repository_index`, `git_index_add_bypath` or `git_index_add_all`, `git_index_write` |
| `git reset -- <pathspec>` | `git_reset_default` |
| `git commit` | `git_index_write_tree`, `git_signature_default`, `git_commit_create` with `update_ref = "HEAD"` |
| `git switch` | `git_revparse_single`, `git_checkout_tree` (`GIT_CHECKOUT_SAFE`), `git_repository_set_head` |
| `git clone` | `git_clone`: `git_repository_init_ext`, `git_remote_create`, `git_remote_fetch` (`smart_protocol.c`, `indexer.c`), `git_checkout_head` |
| `git cat-file` | `git_revparse_single`, `git_odb_read` / `git_odb_read_header`, `git_object_lookup` |
| `git unpack-objects` | no direct equivalent: `git_odb_write_pack` with `git_indexer` keeps a pack; exploding to loose objects needs `git_odb_write` per object |
| `git hash-object -w` | `git_odb_hashfile` (hash only), `git_blob_create_from_disk` or `git_odb_write` |
| `git ls-tree` | `git_tree_lookup`, `git_tree_walk`, `git_tree_entry_byindex` |
| `git mktag` | `git_tag_create_from_buffer` (`force = 0`), or `git_tag_annotation_create` |
| `git show-ref` | `git_reference_foreach` / `git_reference_iterator_new`, `git_reference_peel` |
| `git update-ref` | `git_reference_create_matching` (old-value check), `git_reference_delete`; `git_transaction_*` for `--stdin` |
