# Conversion: `attr`, `convert` and filters

Status: **decided, not ported.** Files are converted as in git, including
filters. Filters, and Git LFS in particular, are wanted soon, so they come
right after line endings.

Until then `inkwell::convert` only has the settings that turn conversions on,
and `Repository` refuses files that they or attributes could affect; see
`plan/repository.md`.

## Order

1. **`attr` and line endings**: `text`, `eol`, the older `crlf`, and
   `core.autocrlf`, `core.eol`, `core.safecrlf`. All of `attr` is needed
   first, since only it tells which conversions apply to a file. From here on,
   only files with a conversion that is not ported are refused, instead of
   every file below a `.gitattributes`.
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

- **`IndexRepository::hash_file` gets the index**, so far only to look for
  `.gitattributes`. It also has to read them from there. With `text=auto`, git
  leaves CRLF alone if the indexed blob already has it.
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

Compare the stored objects and the files written with the installed `git`, for
the same attributes and settings. `git/t/helper/test-rot13-filter.c` is git's
own test filter for the `process` protocol. Git LFS itself is not installed on
the development machine, and should be tried before calling this done.
