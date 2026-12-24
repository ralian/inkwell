# inkwell-cli

The `ink` command-line tool, built on the `inkwell` library (`../inkwell`).

| Command | What it does |
|---|---|
| `ink commit` | Record what is staged, with `-m`, `-F` or an editor |

`ink commit` fails where git would run a hook or sign the commit, unless
`--no-verify`, `--no-hooks` or `--no-gpg-sign` says to go without.
`plan/commit.md` lists what else is missing.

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
