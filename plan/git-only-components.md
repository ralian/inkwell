# Git plan components with no libgit2 counterpart

Git’s plan has 292 components and libgit2’s has 187. The two trees use
different names for the same work (`read-cache` vs `index`, `fetch-pack`
vs `fetch`, `revision` vs `revwalk`), so this list is grouped by
subsystem. Both plans already leave out the command-line programs.

These are the major pieces that appear in the git plan and have no
counterpart in the libgit2 plan.

## Server protocol and extra transports

- Server side of the wire protocol: `upload-pack`, `serve`, `ls-refs`,
  `protocol-caps`, `server-info`
- Protocol v2 client pieces: `protocol`, `bundle-uri`,
  `fetch-negotiator`, `negotiator/default`, `negotiator/noop`,
  `negotiator/skipping`
- Partial clone: `promisor-remote`, `list-objects-filter`,
  `list-objects-filter-options`, `fetch-object-info`
- Remote helpers: `transport-helper`

Dumb HTTP (`walker`, `http-walker`) moved to `graphs/webserver.dot`
with the rest of the smart-HTTP / web stack.

libgit2 is a client and speaks the older smart protocol. Its fetch path
does have basic want/have negotiation.

## Vendored libraries that git keeps in-tree

- Reftable implementation: `reftable/basics`, `reftable/block`,
  `reftable/blocksource`, `reftable/error`, `reftable/fsck`,
  `reftable/iter`, `reftable/merged`, `reftable/pq`, `reftable/record`,
  `reftable/stack`, `reftable/system`, `reftable/table`,
  `reftable/tree`, `reftable/writer`. libgit2 builds this from
  `deps/reftable`, which the plan excludes; only `refdb_reftable` is in
  the libgit2 plan.
- Diff engine: `xdiff/xdiffi`, `xdiff/xemit`, `xdiff/xhistogram`,
  `xdiff/xmerge`, `xdiff/xpatience`, `xdiff/xprepare`, `xdiff/xutils`.
  libgit2 excludes `deps/xdiff` and keeps only the `diff_xdiff` wrapper.
- zlib wrapper: `git-zlib`. libgit2 excludes bundled zlib and keeps
  `zstream`.

## Pack maintenance, bitmaps, and integrity

- Repack/GC: `repack`, `repack-cruft`, `repack-filtered`,
  `repack-geometry`, `repack-midx`, `repack-promisor`, `pack-write`,
  `pack-check`, `prune-packed`, `reachable`, `pack-refs`
- Bitmaps: `pack-bitmap`, `pack-bitmap-write`, `pseudo-merge`,
  `ewah/bitmap`, `ewah/ewah_bitmap`, `ewah/ewah_io`, `ewah/ewah_rlw`
- Pack extras: `delta-islands`, `pack-mtimes`
- Object checking: `fsck`, `tree-verify`, `connected`
- Hash interop: `object-file-convert` (SHA-1 ↔ SHA-256 object
  conversion)

libgit2 can read and write packs, midx files, and commit-graphs. It has
no `.bitmap` support and no `git gc`/`repack` stack.

## Index, checkout, and working tree

- Fsmonitor: `fsmonitor`, `fsmonitor-ipc`, `fsmonitor-settings`,
  `unix-socket`, `unix-stream-server`
- Index formats: `sparse-index`, `split-index`
- Checkout machinery: `unpack-trees`, `entry`, `parallel-checkout`
- Interactive staging: `add-interactive`, `add-patch`

libgit2’s index understands the `TREE`, `REUC`, and `NAME` extensions.
It has its own checkout and status APIs.

## History rewriting and merge extras

- Sequencer: `sequencer`, `rebase-interactive`, `replay`
- Merge internals: `merge-ort`, `merge-ort-wrappers`, `rerere`,
  `fmt-merge-msg`
- Notes merge: `notes-merge`

libgit2 has rebase, cherry-pick, revert, and merge as separate APIs. It
does not have git’s todo-list sequencer, interactive rebase, ORT, or
rerere.

## Log, search, and porcelain helpers

- Log formatting: `pretty`, `log-tree`, `ref-filter`, `reflog-walk`
- Path and range history: `line-log`, `line-range`, `range-diff`,
  `bisect`
- Search: `grep`, `kwset`
- Archives: `archive`, `archive-tar`, `archive-zip`
- Mailbox parsing: `mailinfo`
- Replace refs: `replace-object` (libgit2 has grafts)

## Signing, hooks, and tracing

- `gpg-interface` (libgit2 can extract `gpgsig` fields)
- `hook`
- Trace2: `trace2`, `trace2/tr2_cfg`, `trace2/tr2_cmd_name`,
  `trace2/tr2_ctr`, `trace2/tr2_dst`, `trace2/tr2_sid`,
  `trace2/tr2_sysenv`, `trace2/tr2_tbuf`, `trace2/tr2_tgt_event`,
  `trace2/tr2_tgt_normal`, `trace2/tr2_tgt_perf`, `trace2/tr2_tls`,
  `trace2/tr2_tmr`. libgit2 has a simpler `trace`.

## Runtime and terminal helpers kept in the git plan

The plan keeps these because git library code still calls them:
`parse-options`, `parse-options-cb`, `pager`, `color`, `column`,
`editor`, `prompt`, `progress`, `help`, `advice`, `gettext`. Also
process/setup pieces such as `run-command`, `sub-process`, `setup`,
`environment`, `exec-cmd`, `common-init`, `common-exit`, `sigchain`,
and `diagnose`.

## Shared core

Shared core that both plans do cover, under different names, includes
objects, the ODB, refs, config, index, attributes, diff, apply, merge,
checkout, remotes, fetch/push, submodules, worktrees, notes, bundles,
blame, and commit-graph/midx.
