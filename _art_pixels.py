from __future__ import annotations


def pad_rows(rows: list[str]) -> list[str]:
    if len(rows) % 2:
        rows = rows + ["." * len(rows[0])]
    width = max(len(row) for row in rows)
    return [row.ljust(width, ".") for row in rows]


def halfblock(rows: list[str], fill: str = "X") -> list[str]:
    rows = pad_rows(rows)
    width = len(rows[0])
    out: list[str] = []
    for y in range(0, len(rows), 2):
        top = rows[y]
        bot = rows[y + 1]
        chars: list[str] = []
        for x in range(width):
            t = top[x] == fill
            b = bot[x] == fill
            if t and b:
                chars.append("█")
            elif t:
                chars.append("▀")
            elif b:
                chars.append("▄")
            else:
                chars.append(" ")
        out.append("".join(chars).rstrip())
    return out


def overlay(lines: list[str], patches: dict[tuple[int, int], str]) -> list[str]:
    grid = [list(line) for line in lines]
    width = max(len(row) for row in grid)
    for row in grid:
        row.extend([" "] * (width - len(row)))
    for (y, x), ch in patches.items():
        grid[y][x] = ch
    return ["".join(row).rstrip() for row in grid]


def show(title: str, lines: list[str]) -> None:
    print(f"\n===== {title} =====")
    width = max(len(line) for line in lines)
    print("".join(str(i % 10) for i in range(width)))
    for line in lines:
        print(line)


BIRD = [
    "......................................",
    "........................XXXXXX........",
    "......................XXXXXXXXXX......",
    ".....................XXXXXXXXXXXX.....",
    "....................XXXXXXeeXXXXXX....",
    "...................XXXXXXXeeXXXXXXX...",
    "............XX....XXXXXXXXXXXXXXXXX...",
    "..........XXXX..XXXXXXXXXXXXXXXXXXX...",
    ".........XXXXXXXXXXXXXXXXXXXXXXXXXX...",
    "........XXXXXXXXXXXXXXXXXXXXXXXXXXX...",
    "........XXXXXXXXXXXXXXXXXXXXXXXXXX....",
    ".........XXXXXXXXXXXXXXXXXXXXXXXX.....",
    "..........XXXXXXXXXXXXXXXXXXXXXX......",
    "...........XXXXXXXXXXXXXXXXXXXX.......",
    "............XXXXXXXXXXXXXXXXXX........",
    "..............XXXXXXXXXXXXXX..........",
    "................XX......XX............",
    "................XX......XX............",
    "...............XXX......XXX...........",
    "..............XXXX......XXXX..........",
    "......................................",
    "......................................",
]

BIRD_WING = [
    "......................................",
    "........................XXXXXX........",
    "......................XXXXXXXXXX......",
    ".....................XXXXXXXXXXXX.....",
    "....................XXXXXXeeXXXXXX....",
    "...................XXXXXXXeeXXXXXXX...",
    "............XX....XXXXXXXXXXXXXXXXX...",
    "..........XXXX..XXXXXXXXXXXXXXXXXXX...",
    ".........XXXXXXXXXXXXXXXXXXXXXXXXXX...",
    "........XXXXXXXXXXXXXXXXXXXXXXXXXXX...",
    "........XXXXXXXXXXXXXXXXXXXXXXXXXX....",
    ".........XXXXXXXXXXXXXXXXXXXXXXXX.....",
    "..........XXXXXXXXXXXXXXXXXXXXXX......",
    "...........XXXXXXXXXXXXXXXXXXXX.......",
    "............XXXXXXXXXXXXXXXXXX.XX.....",
    "..............XXXXXXXXXXXXXX...XX.....",
    "................XX......XX......XX....",
    "................XX......XX.......X....",
    "...............XXX......XXX...........",
    "..............XXXX......XXXX..........",
    "......................................",
    "......................................",
]


if __name__ == "__main__":
    raw = halfblock(BIRD)
    show("raw", raw)
    tuned = overlay(
        raw,
        {
            (2, 24): "•",
            (5, 10): "░",
            (5, 11): "▒",
            (5, 12): "▓",
            (6, 11): "▒",
            (6, 12): "▓",
        },
    )
    show("tuned", tuned)

    raw_tail = halfblock(BIRD_WING)
    show("raw tail", raw_tail)
    tuned_tail = overlay(
        raw_tail,
        {
            (2, 24): "•",
            (5, 10): "░",
            (5, 11): "▒",
            (5, 12): "▓",
            (6, 11): "▒",
            (6, 12): "▓",
        },
    )
    show("tuned tail", tuned_tail)

    perch = tuned + ["            ▔▔▔▔▔▔▔▔▔▔▔▔▔▔"]
    show("with perch", perch)
