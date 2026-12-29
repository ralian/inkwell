from __future__ import annotations

import unicodedata
from pathlib import Path


def east_asian_width(ch: str) -> str:
    return unicodedata.east_asian_width(ch)


def report_file(path: Path) -> None:
    text = path.read_text(encoding="utf-8")
    print(f"=== {path} ===")
    for i, line in enumerate(text.splitlines(), start=1):
        widths = []
        for ch in line:
            if ch == " ":
                continue
            widths.append(f"{ch} U+{ord(ch):04X} {east_asian_width(ch)}")
        if widths:
            print(f"{i:3d} vis={len(line.rstrip())} {line.rstrip()}")
            print("     " + " | ".join(widths))


def report_chars(chars: str) -> None:
    print("=== candidate glyphs ===")
    for ch in chars:
        name = unicodedata.name(ch, "?")
        print(f"U+{ord(ch):04X} {ch}  EAW={east_asian_width(ch)}  {name}")


if __name__ == "__main__":
    report_file(Path("bird_terminal_art.txt"))
    report_chars(
        "╱∠⋂ᛶ︳﹏─│┌┐└┘├┤┬┴┼╭╮╰╯╲▀▄█▌▐░▒▓●○◐◑▲△▼▽■□▪▫◆◇·•∙"
        "═║╔╗╚╝╠╣╦╩╬━┃┏┓┗┛┣┫┳┻╋▔▕▖▗▘▙▚▛▜▝▞▟←↑→↓"
        "▁▂▃▄▅▆▇▉▊▋▍▎▏▐"
    )
