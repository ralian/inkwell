# Git `object-name`: names of objects

`inkwell::object_name` turns names such as `HEAD~2`, `v1.0^{tree}`, `1a2b3c4`,
`main@{yesterday}` or `HEAD:src/lib.rs` into object IDs, and shortens IDs and
the names of refs. It covers all of `git/object-name.c`, and the parts of
other files that it needs. It is written once with `maybe-async`, for any
`ObjectStore` and `RefStore`.

```rust
let settings = NameSettings::from_config(HashAlgo::Sha1, &config)?;
let mut names = Names::new(&repo, &settings);
let found = names.resolve(b"HEAD:src/lib.rs", &ResolveOptions::default()).await?;
println!("{} {:?}", names.abbreviate(&found.oid, None).await?, found.mode);
```

In Python, these are methods of `inkwell.repository.Repository`, and
`inkwell.object_name` has the values and exceptions they use:

```python
repo = Repository(".git", ".", HashAlgo.SHA1, config=[("core.abbrev", "12")])
print(repo.resolve_name("HEAD~2").oid)
```

No configuration is read here. The caller passes the entries, from
`Config::entries` (`plan/config.md`) or from what `git config --list -z` prints,
and `from_config` takes the ones that matter:
`branch.*`, `remote.*`, `url.*`, `push.default`, `core.abbrev`,
`core.disambiguate` and `core.warnAmbiguousRefs`.

## API

| Git | Rust | Python (`Repository`) |
|---|---|---|
| `repo_get_oid`, `get_oid_with_context`, `repo_get_oid_commit` and the like | `Names::resolve` | `resolve_name` |
| `GET_OID_COMMITTISH` and the like, `_FOLLOW_SYMLINKS`, `_REQUIRE_PATH` | `ResolveOptions` | `NameOptions` |
| `repo_get_oid_mb` | `Names::resolve_merge_base` | `resolve_merge_base` |
| `repo_get_merge_bases` | `Names::merge_bases` | `merge_bases` |
| `repo_peel_to_type`, `deref_tag` | `Names::peel` | `peel` |
| `repo_find_unique_abbrev` | `Names::abbreviate` | `abbreviate` |
| `repo_for_each_abbrev` | `ObjectStore::find_prefix` | `find_prefix` |
| `repo_dwim_ref`, `repo_dwim_log` | `Names::dwim_ref`, `dwim_log` | `dwim_ref`, `dwim_log` |
| `refs_shorten_unambiguous_ref` | `Names::shorten_ref` | `shorten_ref` |
| `repo_interpret_branch_name` | `Names::interpret_branch_name` | `interpret_branch_name` |
| `branch_get_upstream`, `branch_get_push` | `Names::upstream`, `push_target` | `upstream`, `push_target` |
| `copy_branchname`, `check_branch_ref`, `check_tag_ref` | `Names::branch_name`, `Names::branch_ref`, `tag_ref` | `branch_ref`, `object_name.tag_ref` |
| `approxidate_careful`, `show_date` | `date::approxidate`, `date::show_date` | `object_name.approxidate` |

These modules hold what was ported from other files:

| Module | From |
|---|---|
| `object` | parsing in `commit.c`, `tag.c` and `tree-walk.c`, as owned values. Making commits is in `commit` (`plan/commit.md`) |
| `commit_reach` | merge bases in `commit-reach.c`, with one table per walk (`docs/departures/caching.md`) |
| `tracking` | the settings in `remote.c`, and matching in `refspec.c` |
| `date` | reading dates as people write them (`approxidate`) or in full (`parse_date`, for `GIT_AUTHOR_DATE` and the like), the local time zone, and two of the formats |

## Where Rust differs from git

| Case | Git | Rust |
|---|---|---|
| Errors | printed or silent, depending on flags | always a `NameError` with git's explanation |
| Warnings | printed | collected in `Names::warnings` |
| Text in `@{...}` that contains `}`, as in `HEAD@{1}^{tag}` when `HEAD` is no tag | read as a date, ignoring unknown words, so it finds some commit | an error |
| `^{type}` | also accepts text after some of the types | the type must be exact |
| `v1-3-gabcd` when `abcd` is ambiguous | reported as missing | reported as ambiguous |
| A SHA-1 ID followed by more digits | the digits are ignored | not found |
| `@{-1}` that leads to itself | endless recursion | stops after 10 steps |
| A symbolic link that leaves the tree | a result without an ID | an error with the link's target |
| `HEAD:` | the mode is not set | mode 040000 |
| Packs that appear while the store is open | looked for only if nothing is found | always looked for when a short ID is used |
| `:/text`, `^{/text}` | POSIX regular expressions | the `regex` crate; see `plan/regexp.md` |
| Dates before 1970 | wrap around | 0 |
| Local time | the system's | UTC on systems other than Unix |

`git rev-parse` also accepts `^name`, `a..b` and options. That syntax belongs
to the command, and names several objects, so it is refused here. `A...B` is
only accepted by `resolve_merge_base`.

The date words follow the sources in `git/`, which are newer than git 2.53:
that version does not know `today`, and gives other times for `yesterday`,
`noon`, `midnight` and `tea`. `@{p}` is new as well.

## Not ported

- `.git/remotes`, `.git/branches`, grafts and replaced objects.
- Commit messages are searched as they are stored, not converted to UTF-8.
- A sparse index is not expanded. Paths inside its directories are looked up
  in their trees.
- `GET_OID_HASH_ANY`: IDs have the repository's algorithm.
- The multi-pack index and the commit-graph, which only make things faster.

## Tests

- `rust/inkwell/tests/object_name.rs` resolves several hundred names with
  `Names` and the installed git, in a repository with branches, tags of every
  type, a merge, reflogs, conflicts and broken refs. IDs, warnings and most
  error messages must be the same. It does so for short IDs with objects that
  collide, symbolic links, merge bases in random histories and a shallow
  clone, and short names of refs too. `differences_from_git` pins the table
  above.
- `rust/inkwell/tests/date.rs` compares dates in several time zones, random
  ones included.
- `tests/test_object_name.py` tests the Python binding.
