# Git `varint` and git's other variable-length integers

Git stores integers in three variable-length formats. All of them split the
number into 7-bit groups and set bit 7 (`0x80`) of a byte when another byte
follows. `inkwell::varint` implements all three, so the components that use
them (`read-cache`, `dir`, `packfile`, `pack-write`, `patch-delta`,
`diff-delta`) share one implementation.

| Format | Byte order | Twist | Used for |
|---|---|---|---|
| Offset varint | most significant group first | each continuation byte adds 1 | `varint.c`: index v4 path prefixes, the untracked cache; the same bytes, inline, for `OFS_DELTA` base offsets |
| Size varint | least significant group first | none (plain LEB128) | the source and target sizes at the start of a delta |
| Pack object header | least significant group first | type in bits 4–6 of the first byte, which holds only 4 size bits | every object in a pack |

The `+1` in the offset varint makes every encoding unique: `80 00` is 128,
not a second spelling of 0, so two bytes reach 16 511 instead of 16 383.

`rust/inkwell/tests/varint.rs` compares every function with the real C code,
37 033 checks in all: it compiles `varint.c`, includes `delta.h`, and copies
`unpack_object_header_buffer` and `encode_in_pack_object_header` out of
`packfile.c` and `pack-write.c` at test time.

## API

Encoders append to a `Vec<u8>` and return the bytes written. Decoders read
from the start of a slice and return `Option` of the value and bytes used.

| Git | Rust |
|---|---|
| `encode_varint` (`varint.c`); `OFS_DELTA` writer in `builtin/pack-objects.c`; libgit2 `git_encode_varint` | `push_varint` |
| `decode_varint` (`varint.c`); `OFS_DELTA` reader in `get_delta_base` (`packfile.c`); libgit2 `git_decode_varint` | `decode_varint` |
| size writer in `create_delta` (`diff-delta.c`) | `push_size` |
| `get_delta_hdr_size` (`delta.h`) | `decode_size` |
| `encode_in_pack_object_header` (`pack-write.c`) | `push_object_header` |
| `unpack_object_header_buffer` (`packfile.c`) | `decode_object_header` |

`encode_varint(value, NULL)`, which git uses to measure an encoding, is
`push_varint` into a scratch `Vec`.

## Where Rust differs from git on bad input

Valid encodings decode exactly as in git. Bad ones give `None` in Rust:

| Input | Git | Rust |
|---|---|---|
| offset varint runs past the buffer | reads past the end | `None` |
| offset varint overflows 64 bits | returns 0, pointer not advanced | `None` |
| size varint runs past the buffer | returns the bits read so far | `None` |
| size varint overflows 64 bits | dies (`size_t overflow`); undefined past a 64-bit shift | `None` |
| object header truncated or over 9 bytes | "bad object header", 0 bytes used | `None` |
| object type outside 1–7 when encoding | dies (`bad type`) | `None`, nothing written |

Kept from git on purpose:

- **Object header sizes are capped at 60 bits when reading** but not when
  writing. A size of 2⁶⁰ or more encodes in 10 bytes, which the reader
  rejects.
- **Decoded object types are not checked.** 0 and the reserved 5 come back
  like any other type, and the encoder accepts 5.
- **Zero groups never overflow a size varint.** Redundant `80` bytes are
  accepted at any length, as git's shift check allows.

libgit2 reads delta and object headers with its own limits (`hdr_sz` in
`delta.c`, `packfile_unpack_header1` in `pack.c`): it allows shifts up to 63
bits and drops bits that do not fit. Rust follows git.

## Not a varint

Delta copy opcodes store their offset and size as up to 4 and 3 little-endian
bytes, with a bitmask in the opcode saying which bytes are present and the
rest zero. That is fixed-width, not variable-length, and stays in
`inkwell::diff_delta` (and later `patch-delta`).
