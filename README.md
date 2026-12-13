# Pyre

Version 0.1. Source-structure analysis for git and libgit2.

The `git/` and `libgit2/` source trees are expected in the repository root
(they are git-ignored).

## Translation-unit graphs

`pyre-tu-graph` (or `uv run python -m pyre`) emits a Graphviz DOT graph whose nodes
are translation units (`foo.c` + `foo.h`) and whose edges are direct
`#include` dependencies, clustered by directory. The git graph leaves out
the command-line interface (`builtin/` and the standalone programs), and the
libgit2 graph leaves out its `src/cli/` command-line tool.

```sh
uv sync

uv run pyre-tu-graph git -I . --exclude t --exclude contrib --exclude oss-fuzz \
    --exclude compat --exclude Documentation --exclude tools \
    --exclude compiler-tricks \
    --exclude builtin \
    $(for f in common-main daemon git http-backend http-fetch http-push \
               imap-send remote-curl scalar shell; do
        echo --exclude $f.c --exclude $f.h; done) \
    --name git -o graphs/git.dot

uv run pyre-tu-graph libgit2 --src src --exclude src/cli \
    -I src/libgit2 -I src/util -I include --name libgit2 -o graphs/libgit2.dot
```

## Native (Rust) components

Rust code lives in the `rust/` crate and is built with [maturin] and [PyO3]
into the extension module `pyre._native`. A Rust toolchain is required.
`uv sync` rebuilds the extension whenever files under `rust/` change.

```sh
uv sync
uv run python -c "import pyre._native as n; print(n.VERSION)"
```

[maturin]: https://www.maturin.rs
[PyO3]: https://pyo3.rs

### Ported C structs

`rust/git` (`pyre_git`) and `rust/libgit2` (`pyre_libgit2`) hold Rust ports
of the C code, starting with data structures as `#[repr(C)]` types (see
`plan.md`, phase 1). Their tests compile a probe against the real C headers
and check every type's size, alignment, field offsets and bitfields, so they
need the `git/` and `libgit2/` sources and a C compiler (`$CC` or `cc`).
See [`rust/README.md`](rust/README.md) for what is ported and its current
limits.

```sh
cd rust && cargo test --workspace
```
