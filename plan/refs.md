# Git `refs`, `refs/files-backend`, `refs/packed-backend`

`rust/inkwell` ports reading and changing refs in `inkwell::refs`. Code that
needs refs takes the trait `RefStore`, as it takes `odb::ObjectStore` for
objects, never a particular store. `FileRefStore` implements it for the files
in a git directory: loose refs, `packed-refs` and reflogs. Like `odb`, it is
written once with `maybe-async`.

```rust
let refs = FileRefStore::open(git_dir, HashAlgo::Sha1, FileRefOptions::default()).await?;
let log = RefLog {
    committer: b"A <a@example.com> 1700000000 +0000".to_vec(),
    message: b"commit: subject".to_vec(),
    create: false,
};
let update = RefUpdate::new("HEAD", Change::Set(RefValue::Id(new)), Some(log))
    .expecting(Expected::Value(RefValue::Id(old)));
refs.update_refs(&[update]).await?;
```

`commit::NewCommit::write_to_head` makes the update above for a new commit, with
the name for the reflog from `ident` (`plan/commit.md`).

`repository::Repository` is generic over its `RefStore`, and is one itself that
also checks new values; see `plan/repository.md`. In Python, `inkwell.refs` has
`FileRefStore` and the base class `RefStore`.

## Why a trait

- Git and libgit2 already have this boundary: `struct ref_storage_be`
  (`git/refs/refs-internal.h`) and `git_refdb_backend`
  (`libgit2/include/git2/sys/refdb_backend.h`).
- Git's second backend, `reftable`, can be added without changing callers.
- It leaves room for stores written in Python; see "Stores written in
  Python" in `plan/odb.md`.

## API

| Git | Rust |
|---|---|
| `struct ref_storage_be` | `RefStore` |
| `files_ref_store_init` | `FileRefStore::open` |
| `core.logAllRefUpdates`, `core.sharedRepository`, `core.filesRefLockTimeout`, `core.packedRefsTimeout` | `FileRefOptions`, `FileRefOptions::from_config` |
| `refs_read_raw_ref`, `refs_read_symbolic_ref` | `RefStore::read_ref` |
| `refs_resolve_ref_unsafe` | `resolve_ref`, for any store |
| `refs_for_each_ref`, iterators | `RefStore::list_refs`, which returns a `RefList` |
| `ref_transaction_begin`, `_update`, `_create`, `_delete`, `_verify`, `_commit` | `RefStore::update_refs` with a slice of `RefUpdate` |
| `REF_NO_DEREF`, `REF_SKIP_CREATE_REFLOG`, `REF_FORCE_CREATE_REFLOG` | `RefUpdate::follow`, `RefUpdate::log`, `RefLog::create` |
| null `old_oid`, null `new_oid` | `Expected::Missing`, `Change::Delete` |
| `enum ref_transaction_error` and messages | `RefError` |
| `refs_for_each_reflog_ent` | `RefStore::read_reflog` |
| `check_refname_format`, `refname_is_safe`, `is_root_ref_syntax`, `is_pseudo_ref` | the same names |

In Python a value is an `ObjectId`, or a `str` for a symbolic ref. `RefUpdate`
takes one as `new` and `expected`, or a member of `Change` and `Expected`. Names
and messages are `str`; bytes that are not UTF-8 are escaped as in file names
(`surrogateescape`). `RefError` is split into subclasses by what a caller can do
about it, and file system errors are `OSError`.

## Decisions

- **Each store follows `HEAD` itself.** Updating `HEAD` changes the branch
  while both are locked, so `HEAD` cannot change in between. Shared code above
  the trait could not promise that.
- **One call for a whole transaction.** No transaction is left open between
  calls. The `prepare` command of `git update-ref --stdin` needs a second
  phase, which can be added later.
- **The `reference-transaction` hook is optional.** `FileRefStore` runs it only
  if it was given hooks (`with_hooks`), as `ink commit` does. A hook that refuses
  gives `RefError::Hook`, and nothing changes. See `plan/hook.md`.
- **Atomic only until the first rename.** Everything is locked and checked
  before anything changes. After that, files are renamed one by one, so a crash
  or an I/O error can leave some of the changes made, as in git.
- **Listing returns everything at once**, which is simple for stores in Python
  and for `async`, but takes memory with very many refs.

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| Well-formed names outside `refs/` that are not in capitals, such as `config` | read and written in the git directory | `InvalidName` |
| A symbolic ref to an invalid name, such as `refs/../../x` | followed when it is updated | `Broken` |
| Damaged refs in a listing | left out, with a warning at most | in `RefList::problems` |
| A damaged line in `packed-refs` | dies when it reaches the line | an error for every read that needs the file |
| `verify` of `HEAD` | adds an entry to its reflog that says the branch was deleted | nothing is logged |
| Refused update of a ref in a new directory | the empty directory can stay | removed |
| Rewriting `packed-refs` | the header always says `fully-peeled` | the header keeps saying what the old one did |

Short names (`repo_dwim_ref`, `refs_shorten_unambiguous_ref`) are in
`object_name`, because `@{u}` and the like need more than refs; see
`plan/object-name.md`.

## Not ported

- **Checking objects.** Git refuses a new value that does not exist, and one
  that is not a commit for a branch. `FileRefStore` has no access to objects;
  `Repository` checks this.
- Linked work trees (`commondir`, `worktrees/<name>/HEAD`) and `reftable`.
  `FileRefStore::open` refuses both with `Unsupported`.
- Packing refs. `packed-refs` is only rewritten to delete refs from it.
- Renaming and copying refs, expiring and deleting reflogs, creating a store
  on disk, and checking it (`fsck`).
- Peeling tags that `packed-refs` has no record of; hidden refs and namespaces.
  `Names::peel` peels any object.
- `core.ignoreCase`: on file systems that ignore case, names that differ only
  in case are not told apart.
- `core.preferSymlinkRefs`: symbolic links are read, but not written.
- `core.fsync`: refs are not synced, which is git's default.
- Batches in which single updates may fail (`REF_TRANSACTION_ALLOW_FAILURE`).

## Tests

`rust/inkwell/tests/refs.rs` makes the same random transactions with
`FileRefStore` and `git update-ref --stdin` in two repositories, packing refs
in between. Both must accept or refuse each one, and leave the same refs,
`packed-refs` and reflogs. Name rules are compared with
`git check-ref-format`. Other tests cover each kind of refusal, held locks,
symbolic refs, and threads that update a branch while git packs it.
`tests/test_refs.py` tests the Python binding.
