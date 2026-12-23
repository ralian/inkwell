# inkwell

Version 0.1. A Rust port of git and libgit2 components, with Python bindings.

The `git/` and `libgit2/` source trees are expected in the repository root
(they are git-ignored).

## Translation-unit graphs

The scripts that analyze the structure of the C sources are in `plan/`, next
to the conversion plan they generate. They are not part of the `inkwell`
package; run them from the repository root.

`plan.tu_graph` emits a Graphviz DOT graph whose nodes are translation
units (`foo.c` + `foo.h`) and whose edges are direct
`#include` dependencies, clustered by directory. The git graph leaves out
the command-line interface (`builtin/` and the standalone programs), and the
libgit2 graph leaves out its `src/cli/` command-line tool. Email tooling
(`mailinfo`, libgit2 `email`), git `base85`, interactive staging
(`add-interactive`, `add-patch`), and terminal helpers (`pager`, `editor`,
`prompt`, `color`, `column`, `progress`, `help`, `advice`, `gettext`,
`alias`, `parse-options`, `parse-options-cb`, `levenshtein`) are also left
out.

Smart HTTP and the same-layer web stack (HTTP clients and servers, TLS,
HTTP authentication, dumb-HTTP walkers) live in `graphs/webserver.dot`.
Those units will be reimplemented in Python. Pack streaming stays in the
git and libgit2 graphs: `pkt-line`, `sideband`, protocol negotiation,
`fetch-pack` / `send-pack` / `upload-pack`, and libgit2's `smart`,
`smart_pkt`, and `smart_protocol`.

```sh
uv sync

uv run python -m plan.tu_graph git -I . --exclude t --exclude contrib --exclude oss-fuzz \
    --exclude compat --exclude Documentation --exclude tools \
    --exclude compiler-tricks \
    --exclude builtin \
    --exclude common-main --exclude daemon --exclude git \
    --exclude http --exclude http-backend --exclude http-fetch \
    --exclude http-push --exclude http-walker --exclude imap-send \
    --exclude remote-curl --exclude scalar --exclude shell \
    --exclude walker --exclude credential \
    --exclude base85 --exclude mailinfo \
    --exclude add-interactive --exclude add-patch \
    --exclude pager --exclude editor --exclude prompt \
    --exclude color --exclude column --exclude progress \
    --exclude help --exclude advice --exclude gettext \
    --exclude alias --exclude parse-options --exclude parse-options-cb \
    --exclude levenshtein \
    --name git -o graphs/git.dot

uv run python -m plan.tu_graph libgit2 --src src --exclude src/cli \
    --exclude src/libgit2/email \
    --exclude src/libgit2/transports/http \
    --exclude src/libgit2/transports/httpclient \
    --exclude src/libgit2/transports/httpparser \
    --exclude src/libgit2/transports/winhttp \
    --exclude src/libgit2/transports/auth \
    --exclude src/libgit2/transports/auth_gssapi \
    --exclude src/libgit2/transports/auth_ntlmclient \
    --exclude src/libgit2/transports/auth_sspi \
    --exclude src/libgit2/streams/tls \
    --exclude src/libgit2/streams/openssl \
    --exclude src/libgit2/streams/openssl_dynamic \
    --exclude src/libgit2/streams/openssl_legacy \
    --exclude src/libgit2/streams/mbedtls \
    --exclude src/libgit2/streams/schannel \
    --exclude src/libgit2/streams/stransport \
    -I src/libgit2 -I src/util -I include --name libgit2 -o graphs/libgit2.dot

uv run python -m plan.webserver_graph -o graphs/webserver.dot
uv run python -m plan.plan # plan/plan.md, from the git and libgit2 graphs
```

## Native (Rust) components

Rust code lives in the `rust/` crate and is built with [maturin] and [PyO3]
into the extension module `inkwell._native`. A Rust toolchain is required.
`uv sync` rebuilds the extension whenever files under `rust/` change.

```sh
uv sync
uv run python -c "import inkwell._native as n; print(n.VERSION)"
```

`inkwell.odb` has the object types and `hash_object` from `rust/inkwell`.
`FileObjectStore` reads the packs and loose objects of a repository and writes
loose objects (`plan/odb.md` lists its limits), and `ObjectStore` is the base
class for object stores written in Python:

```python
from inkwell.odb import FileObjectStore, HashAlgo, ObjectType

store = FileObjectStore(".git/objects", HashAlgo.SHA1)
oid = store.write_object(ObjectType.BLOB, b"hello\n")
print(oid, store.read_object(oid))
```

`inkwell.refs` does the same for refs and reflogs, with `FileRefStore` and the
base class `RefStore` (`plan/refs.md`). `inkwell.repository.Repository` joins
both kinds of stores, and checks that a ref's new value exists and that
branches point to commits:

```python
from inkwell.odb import HashAlgo
from inkwell.refs import RefLog, RefUpdate
from inkwell.repository import Repository

repo = Repository(".git", ".", HashAlgo.SHA1)
head = repo.resolve_ref("HEAD")
log = RefLog("A <a@example.com> 1700000000 +0000", "branch: Created from HEAD")
repo.update_refs([RefUpdate("refs/heads/topic", head.oid, log=log)])
```

`Repository` also resolves the names of objects that `git rev-parse` knows, and
shortens IDs and refs. `inkwell.object_name` has the options and exceptions
(`plan/object-name.md`). Names such as `@{upstream}` depend on the
configuration, which is passed as `config`:

```python
config = [("branch.main.remote", "."), ("branch.main.merge", "refs/heads/dev")]
repo = Repository(".git", ".", HashAlgo.SHA1, config=config)
found = repo.resolve_name("HEAD:README.md")
print(repo.abbreviate(found.oid), oct(found.mode), repo.upstream("main"))
```

Run the Python tests, which need `git` on the `PATH`, with:

```sh
uv run pytest
```

[maturin]: https://www.maturin.rs
[PyO3]: https://pyo3.rs

### Ported C structs

`rust/inkwell` holds the types needed for the git and libgit2 conversions.
The crates.io package is `inkwell-vcs`; the library is imported as `inkwell`.
Collection types are aliases of standard-library containers; remaining types
that still have to match a C layout are `#[repr(C)]` (see `plan/plan.md`). Their tests compile a probe against the real C headers
and check those layouts, so they need the `git/` and `libgit2/` sources
and a C compiler (`$CC` or `cc`).
See [`rust/README.md`](rust/README.md) for what is ported and its current
limits.

```sh
cd rust && cargo test --workspace
```
