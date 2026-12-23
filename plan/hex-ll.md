# Git `hex-ll` and the Rust standard library

Git's `hex-ll.c` and `hex-ll.h` convert ASCII hexadecimal digits. A 256-byte
table, `hexval_table`, maps each byte to 0–15 or -1. `hexval` looks up that
table. `isxdigit` in `sane-ctype.h` tests the same table. `hexval` matches
`char::from(c).to_digit(16)` for every byte, so `rust/inkwell` does not keep
the table and does not wrap `hexval`. Callers convert the byte and use
`to_digit(16)` directly.

`hex2chr` and `hex_to_bytes` have no standard-library equivalent and live in
`inkwell::hex_ll`.

`rust/inkwell/tests/hex_ll.rs` checks every mapping below against the real C
helpers.

## Standard library equivalents

| Git | Rust |
|---|---|
| `hexval` | `char::from(c).to_digit(16)` |
| `isxdigit` | `u8::is_ascii_hexdigit` |

## Git-specific helpers

These are kept in `inkwell::hex_ll`.

| Git | Rust |
|---|---|
| `hex2chr` | `hex2chr` |
| `hex_to_bytes` | `hex_to_bytes` |
