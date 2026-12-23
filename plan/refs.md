# Refs: a trait first

Status: **decided, not ported.** Refs get a trait, as objects have
`odb::ObjectStore`. The files and packed backends are its first
implementation. Code that needs refs takes the trait, never the files
backend. The interface below is a proposal, to be settled during the port.

## Why

- Git and libgit2 already have this boundary: `struct ref_storage_be`
  (`git/refs/refs-internal.h`) and `git_refdb_backend`
  (`libgit2/include/git2/sys/refdb_backend.h`).
- Git has a second backend, `reftable`, which can then be added without
  changing callers.
- It leaves room for stores written in Python; see "Stores written in
  Python" in `plan/odb.md`.

## Proposed interface

```rust
pub trait RefStore {
    /// One ref, without following it: an object ID or a symbolic target.
    async fn read_ref(&self, name: &[u8]) -> Result<Option<RefValue>, RefError>;

    /// All refs under `prefix`, sorted by name.
    async fn list_refs(&self, prefix: &[u8]) -> Result<Vec<Ref>, RefError>;

    /// Check every old value, then make all the changes and log them.
    async fn update_refs(&self, updates: &[RefUpdate]) -> Result<(), RefError>;

    /// The reflog of one ref, oldest entry first.
    async fn read_reflog(&self, name: &[u8]) -> Result<Option<Vec<ReflogEntry>>, RefError>;
}
```

A `RefUpdate` has the name, the new value or a deletion, the expected old
value, whether to follow a symbolic ref, and the reflog's message and
committer.

| Git's backend | Here | Why |
|---|---|---|
| `read_raw_ref`, `read_symbolic_ref` | `read_ref` | one call returns either kind |
| `iterator_begin` and iterator callbacks | `list_refs` returns a `Vec` | simple to implement in Python and in `async` code; costs memory with very many refs |
| `transaction_prepare`, `_finish`, `_abort` | one `update_refs` call | no transaction is left open across calls |
| `enum ref_transaction_error`, and a message | `RefError` | a wrong old value must be distinguishable from an I/O error, so that callers can retry |
| `create_on_disk`, `optimize`, `rename_ref`, `copy_ref`, `reflog_expire`, `fsck` | not in the trait at first | no workflow in `plan/call_flow.md` needs them from every store |

Shared code above the trait, so that each store does not repeat it: checking
names (`check_refname_format`, `refname_is_safe`), following symbolic refs up
to 5 levels, the short-name rules (`ref_rev_parse_rules`), and peeling tags,
which also needs an `ObjectStore`.

## To settle during the port

- **Updating through `HEAD`.** A commit moves the branch and writes the
  reflogs of both the branch and `HEAD`. Git's backends do this while they
  hold the locks. If shared code did it instead, `HEAD` could change between
  reading it and the update.
- **One call or two phases.** A single `update_refs` cannot support the
  `prepare` command of `git update-ref --stdin`. The `reference-transaction`
  hook also needs a point where all refs are locked and nothing has changed.
- **How atomic an update is.** The files backend checks and locks everything
  first, but then renames one ref at a time, so a crash can leave some refs
  moved. The trait should promise only that.
