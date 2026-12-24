# Git `config`: reading

`inkwell::config` reads git's configuration files and the variables that
override them, from `config.c`. Writing (`git config set`) is not
ported, except for the upstream of a branch (`branch::Upstream::save`,
`plan/switch.md`): it replaces the lines in place, or adds a section at the end.

```rust
let env = ConfigEnv::from_vars(|name| std::env::var_os(name))?;
let repo = ConfigRepo { git_dir, common_dir, worktree, branch, worktree_config };
let config = Config::read(&env, Some(&repo)).await?;
let index = IndexConfig::from_config(&config)?;
let refs = FileRefOptions::from_config(&config, bare)?;
let names = NameSettings::from_config(algo, config.entries())?;
```

| Git | Rust |
|---|---|
| `git_system_config`, `git_global_config_paths`, `git_config_from_parameters` | `ConfigEnv::from_vars` |
| `do_git_config_sequence`, `config_with_options`, `git_config_include` | `Config::read` |
| `git_protected_config` | `Config::read` without a repository |
| `git_config_from_file` | `Config::read_file`, which follows no includes |
| `repo_config_get_*` | `Config::value`, `all`, `string`, `bool`, `int`, `path` |
| `git_default_core_config`, `prepare_repo_settings`, `git_config_perm` | `IndexConfig`, `FileRefOptions` and `SharedRepository`, each with `from_config` |

`Config` is a list of keys and values in the order in which they were read, those
of included files after the line that includes them. The last value counts.
Sections and names are in lower case, so `Config::value` takes keys such as
`core.autocrlf`; the part between them is kept as it is.

Other components take their settings from it:

| Settings | Type |
|---|---|
| `core.*` and `index.*` of the index and its files | `read_cache::IndexConfig` |
| `core.logAllRefUpdates`, timeouts of locks | `refs::FileRefOptions` |
| `core.sharedRepository` | `tempfile::SharedRepository` |
| `core.autocrlf`, `core.eol`, `core.safecrlf`, `filter.*`, attributes files | `convert::Conversion` (`plan/convert.md`) |
| `core.excludesFile` | `dir::Excludes` (`plan/dir.md`) |
| `user.*`, `author.*`, `committer.*` | `ident::Ident::new` (`plan/commit.md`) |
| `core.hooksPath`, `hook.*` | `hook::Hooks` (`plan/hook.md`) |
| `branch.*`, `remote.*`, `url.*`, `core.abbrev` and the like | `object_name::NameSettings` |
| `extensions.*`, `core.bare`, `core.worktree` | `setup::RepositoryFormat` (`plan/setup.md`) |

`setup::Discovered::open` applies the first four. Of `core.sharedRepository`,
only refs and reflogs follow it: `FileStore` and the lock of the index do not
(`plan/repository.md`).

If a condition `includeIf.hasconfig:remote.*.url:` comes up, everything is read
again: once to collect the URLs, and once with them.

The environment is only read through the function given to `from_vars`, so a
caller can leave it out. `ConfigEnv::default()` reads no files of the system or
the user.

## Differences from git

- **Only the last value of a key is checked**, when it is asked for. Git also
  refuses earlier values of some `core` settings.
- **The system's files are `/etc/gitconfig`**, or `GIT_CONFIG_SYSTEM`, **and
  `/etc/gitattributes`**. Git has the paths built in, so one in another prefix,
  such as Homebrew's, has them elsewhere. Only the first can be changed with a
  variable. There are no defaults on Windows.
- **`%(prefix)/` paths** are an error in `include.path` and never match in a
  condition, since git's prefix is not known.
- **A relative `includeIf` condition from the command line is an error.** Git
  prints an error and then includes the file.
- **`include` errors have no line number.** Entries do not record where they
  are from.
- `onbranch:` takes the branch from the caller instead of the ref store.
- `hostname:` needs Unix, and so does `~user`.
- `GIT_INDEX_VERSION` and `GIT_ALLOW_NULL_SHA1` are left to the caller.
- `feature.manyFiles` does not turn on the untracked cache.

## Tests

`rust/inkwell/tests/config.rs` compares with `git config --list -z`: random
files, with the line number of the error if there is one, the order of files,
the variables, and includes. The conditions `worktree:` and `hostname:` are
newer than git 2.53 and are tested on their own.
