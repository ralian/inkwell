"""A `filter.<name>.process` program that swaps upper and lower case.

Usage: filter.py LOG CAPABILITY...

Some paths make it misbehave.
"""

import sys

stdin, stdout = sys.stdin.buffer, sys.stdout.buffer


def log(line):
    with open(sys.argv[1], "a") as file:
        file.write(line + "\n")


def read():
    header = stdin.read(4)
    if len(header) < 4:
        log("stop")
        sys.exit()
    size = int(header, 16)
    return stdin.read(size - 4) if size else None


def read_list():
    return list(iter(read, None))


def write(*lines):
    for line in lines:
        stdout.write(b"%04x" % (len(line) + 4) + line)
    stdout.write(b"0000")
    stdout.flush()


log("start")
assert read_list() == [b"git-filter-client\n", b"version=2\n"]
write(b"git-filter-server\n", b"version=2\n")
offered = read_list()
assert offered == [b"capability=clean\n", b"capability=smudge\n", b"capability=delay\n"]
write(*(f"capability={name}\n".encode() for name in sys.argv[2:]))
while True:
    command, path, *details = read_list()
    data = b"".join(read_list())
    name = path.removeprefix(b"pathname=").removesuffix(b"\n").decode()
    details = "".join(f" {detail.decode().strip()}" for detail in details)
    log(f"{command.decode().strip()} {name} {len(data)}{details}")
    kind = name.split("/")[-1]
    if kind in ("error", "abort", "strange"):
        write(f"status={kind}\n".encode())
    elif kind == "late-error":
        write(b"status=success\n")
        write(b"half")
        write(b"status=error\n")
    elif kind == "die":
        sys.exit(1)
    elif kind == "die-late":
        write(b"status=success\n")
        stdout.write(b"0008half")
        sys.exit(1)
    else:
        write(b"status=error\n", b"status=success\n")
        new = data.swapcase()
        write(*(new[at : at + 65516] for at in range(0, len(new), 65516)))
        write(*([b"status=success\n"] if len(data) % 2 else []))
