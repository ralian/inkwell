# Git `setup`: finding the repository

`inkwell::setup` finds the repository that a directory belongs to, as every git
command does when it starts, from `setup.c`. Creating repositories (`git init`)
is not ported.

```rust
let env = SetupEnv::from_vars(|name| std::env::var_os(name))?;
let found = Discovered::find(Path::new("."), &env).await?;
let repo = found.open().await?;
let names = NameSettings::from_config(repo.hash_algo(), found.config.entries())?;
```

| Git | Rust |
|---|---|
| `setup_git_directory`, `repo_discovery_find_dir`, `repo_discover_*` | `Discovered::find` |
| `struct repository_format`, `verify_repository_format` | `RepositoryFormat` |
| `apply_repository_format`, `repo_set_gitdir` | `Discovered::open` |
| `read_gitfile_gently`, `is_git_directory`, `get_common_dir` | private, in `setup::git_dir` |
| `ensure_valid_ownership`, `safe.directory`, `safe.bareRepository` | private, in `setup::owner` |
| `GIT_DIR`, `GIT_WORK_TREE`, `GIT_CEILING_DIRECTORIES` and the like | `SetupEnv::from_vars` |

`Discovered` also has what a command needs besides the repository: the prefix
(the directory it was started in), the branch, the path of the index, the common
directory, and the configuration.

`Discovered::open` passes the settings on: those of the index and the refs, those
that convert files (`Conversion`, `plan/convert.md`), and `GIT_INDEX_FILE`. A
`Repository` that is opened with paths has none of them.

The owner is checked before the repository's own configuration is read, since
that can name programs to run, such as filters. As in git, it is not checked if
`GIT_DIR` names the repository. `safe.directory` and `safe.bareRepository` are
read without the repository's own files.

## Differences from git

- **Nothing global changes.** Git changes to the top of the work tree and sets
  `GIT_DIR` and `GIT_PREFIX`. Here all paths are absolute, and the caller joins
  the prefix to relative paths.
- **`prefix` tells the top from outside.** It is empty at the top of the work
  tree and `None` outside, where git has null for both.
- **A work tree that does not exist is an error** at once. Git fails only when a
  command enters it.
- **Some variables are refused**, because `Repository` expects everything at its
  usual place: `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY`,
  `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_NAMESPACE`, `GIT_SHALLOW_FILE`,
  `GIT_REF_STORAGE_FORMAT`, `GIT_REFERENCE_BACKEND`,
  `GIT_OBJECT_STORAGE_FORMAT` and `GIT_ATTR_SOURCE`.
- **Values of extensions are checked by `open`**, not `find`. It refuses refs or
  objects that are not in files, and `compatObjectFormat`. `Repository::open`
  refuses linked work trees, which `find` does find.
- `open` needs a work tree, so it refuses bare repositories.
- `safe.directory` compares paths exactly, even with `core.ignoreCase`.
- Without user IDs (Windows), the owner is not checked.
- `branch` is where `HEAD` points, even if that is another symbolic ref.

## Tests

`rust/inkwell/tests/setup.rs` compares with `git rev-parse`: the git directory,
the work tree, the prefix, the hash algorithm and the branch, from several
directories, with combinations of the variables and of `core.bare` and
`core.worktree`. It also covers which formats and owners are refused.
