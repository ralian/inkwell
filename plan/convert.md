# Conversion: `attr`, `convert` and filters

Status: **attributes and line endings are ported. Filters, `ident` and other
encodings are not.** Filters, and Git LFS in particular, are wanted soon, so
they come next.

`Repository::attributes` looks up a path (`inkwell::attr`, from `attr.c`), and
`Repository::hash_file` converts line endings (`inkwell::convert`, from
`convert.c`). A file is refused with `Unsupported` only if its own attributes
ask for something that is not ported.

| Git | Rust |
|---|---|
| `git_check_attr`, `git_all_attrs` | `Repository::attributes`, `Attributes::get` and `iter` |
| `ATTR_TRUE`, `ATTR_FALSE`, `ATTR_UNSET` | `AttrState` |
| `parse_attr_line`, `prepare_attr_stack`, `collect_some_attrs` | private |
| `core.autocrlf`, `core.eol`, `core.safecrlf` | `Conversion` |
| `convert_attrs`, `convert_to_git`, `crlf_to_git`, `gather_stats` | private, used by `hash_file` |
| the warnings of `core.safecrlf` | `HashedFile::eol_change`, `AddedFile::eol_change` |

## Differences from git

- **Nothing is cached.** The attributes files are read again for each file that
  is hashed, so a change to them is always noticed. `ink stage -n` takes 0.6 s
  for 10,000 new files, and `git add -n` 0.1 s.
- **What is ignored is not reported**: attributes files that cannot be read or
  are symbolic links, and lines with a bad attribute name, a negative pattern,
  or a macro where none is allowed.
- A byte order mark is also skipped in a `.gitattributes` that is read from the
  index.
- `attr.tree` and `GIT_ATTR_SOURCE` are refused, and so are attributes in a
  directory that a sparse index has only as a whole.
- `builtin_objectmode` is not known.
- Writing files (`crlf_to_worktree`) waits for `entry`.
- `ink stage` has no `--renormalize`; the library does
  (`AddFileOptions::renormalize`).

## Order

1. **`attr` and line endings**: done.
2. **Filters**: `filter.<name>.clean` and `.smudge`, which run once per file,
   then `filter.<name>.process`, which Git LFS uses.
3. **`ident`**.
4. **`working-tree-encoding`**, which needs an encoding library that agrees
   with git's use of `iconv`.

Cleaning (work tree to object) is enough for `git add`. Smudging (object to
work tree) is needed when `entry` writes files, for `git switch` and
`git clone`.

## What filters need

| Component | For |
|---|---|
| `run-command` | starting a command through the shell, with pipes |
| `pkt-line` | the packets of the `process` protocol; the transport needs it too |
| `sub-process` | the handshake, and keeping the process for later files |

- **One command per file.** The contents go to its standard input and the
  result comes from its standard output. Both must be served at the same time,
  or large files block. `%f` in the command is the quoted path.
- **`process`** is one program for all files (protocol `git-filter-client`,
  version 2). If it is set, `clean` and `smudge` are not used. Its
  capabilities are `clean`, `smudge` and `delay`.
- **`delay`** lets the program answer later, so that LFS can download several
  files at once. It is only for checkout and can come last; without it, files
  are fetched one at a time.
- **Failures.** If a filter fails, git uses the contents unfiltered, unless
  `filter.<name>.required` is set. A program that answers `abort` is not asked
  again for that capability. One that breaks the protocol is restarted for the
  next file.

## Changes to what exists

- **Filter processes need an owner.** Git keeps them in a global table until
  it exits. Here a value should own them, so that dropping it stops them.
- **The caller passes the filter settings**, as it does all configuration.
  `Repository` reads no configuration, so no program runs unless the caller
  named it.
- `run-command` has to work in the `sync` and `async` builds.

## Not decided

A file can name a filter that is not configured, for example in an LFS
repository when LFS is not installed. Git then stores the file unchanged,
which commits the large file itself. The choices are to do the same or to
return an error. Until this is decided, such files stay refused.

## Tests

`rust/inkwell/tests/convert.rs` compares attributes with `git check-attr`, for
many lines and for every place that a file can be in. It compares the stored
blobs and the warnings with `git add`, for combinations of attributes, settings
and contents, over new files and over blobs that have CRLF.

For filters, compare the stored objects and the files written with the installed `git`, for
the same attributes and settings. `git/t/helper/test-rot13-filter.c` is git's
own test filter for the `process` protocol. Git LFS itself is not installed on
the development machine, and should be tried before calling this done.
