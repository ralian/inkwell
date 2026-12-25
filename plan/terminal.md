# Color and lists to choose from

These parts of `ink` are its own; git's `color`, `prompt` and `add-interactive`
are not ported.

## Color

`rust/inkwell-cli/src/color.rs` decides for standard output and standard error
separately. The first of these that says something counts:

1. `--color=always` or `--color=never`
2. `NO_COLOR` (off), `CLICOLOR_FORCE` (on), `CLICOLOR=0` (off)
3. `color.ui`: `always`, `never` or `auto`, or a boolean, where true is `auto`
4. whether the stream is a terminal and `TERM` is set, but not to `dumb`

| Text | Color |
|---|---|
| `fatal:`, `error:` | bold red |
| `warning:` | bold yellow |
| lines with `hint:` | yellow |
| `add` and `remove` of `ink stage -v` | green and red |
| the branch and the ID after `ink commit` | green and yellow |

Without color the text is the same, byte for byte. Nothing is filtered out of
the output, since paths can contain any bytes.

### Differences from git

- Git does not look at `NO_COLOR` and the other variables.
- `color.advice` and other settings for single commands or colors have no
  effect.
- Git prints `error:`, `warning:` and what it adds without color.
- `--help` and errors about the options come from `clap` before the
  configuration is read. They follow the variables and the terminal, but not
  `--color` or `color.ui`.

## Lists

With `-i`, `ink switch` shows the local branches, and `ink stage` and
`ink unstage` the files that they would change. `/` filters the list. Escape or
the interrupt key cancels: nothing is changed and the exit status is 1. If
nothing is marked, nothing is changed either. `ink switch` does the same without
`-i` if nothing says what to change to and there is a terminal.

`rust/inkwell-cli/src/prompt.rs` uses the `demand` crate, as mise does, and adds
what it leaves to its callers:

- Standard input and standard error must both be terminals. `demand` does not
  check, and could wait for an answer that never comes.
- The cursor is shown again if reading fails.
- The interrupt key works again afterwards. `demand` leaves a handler behind
  that ignores it.
- Characters that control the terminal are escaped. Paths are quoted as
  `core.quotePath` says.

The index is not locked while a list is shown. `ink stage` looks for changes
again afterwards and takes those that were chosen, by their exact paths.

## Tests

`rust/inkwell-cli/tests/color.rs` and `interactive.rs` run `ink`, the latter in a
pseudo-terminal. They need Unix; lists are not tested on Windows.
