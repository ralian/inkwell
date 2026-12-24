# inkwell-cli

The `ink` command-line tool, built on the `inkwell` library (`../inkwell`).

| Command | What it does |
|---|---|
| `ink stage` | Put changes into the index, by pathspec, `-A` or `-u` |
| `ink unstage` | Take them out again, by pathspec or all |
| `ink commit` | Record what is staged, with `-m`, `-F` or an editor |
| `ink switch` | Change to another branch, or make one with `-c` |

`ink commit` fails where git would run a hook or sign the commit, unless
`--no-verify`, `--no-hooks` or `--no-gpg-sign` says to go without.
`ink stage` and `ink unstage` also need `--no-hooks` if there is a
`post-index-change` hook, and `ink stage` refuses files that need `ident`
or another encoding. Unlike git, it also refuses files whose filter (such as Git
LFS) is not configured, instead of staging them unfiltered.
`ink switch` refuses new files that need `ident` or another encoding.
`plan/commit.md`, `plan/stage.md` and `plan/switch.md` list what else is missing.

Run it from the `rust/` directory, with the arguments for `ink` after `--`:

```sh
cargo run -p inkwell-cli -- --help
```

To put `ink` on your `PATH` (in `~/.cargo/bin` by default):

```sh
cargo install --path inkwell-cli --locked
ink --help
```

Run the tests with:

```sh
cargo test -p inkwell-cli
```
