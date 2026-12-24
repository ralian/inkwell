# inkwell-cli

The `ink` command-line tool, built on the `inkwell` library (`../inkwell`).
It has no commands yet, only `--help` and `--version`.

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
