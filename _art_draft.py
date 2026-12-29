from __future__ import annotations


def show(title: str, lines: list[str]) -> None:
    width = max((len(line) for line in lines), default=0)
    print(f"\n===== {title}  width={width} =====")
    tens = "".join(str((i // 10) % 10) if i % 10 == 0 else " " for i in range(width))
    ones = "".join(str(i % 10) for i in range(width))
    print(tens)
    print(ones)
    for line in lines:
        print(line)
        if len(line) != len(line.rstrip()) or any(ord(ch) > 127 for ch in line):
            bad = [
                f"{ch} U+{ord(ch):04X}"
                for ch in line
                if ord(ch) > 0xFFFF or ch in "︳﹏ᛶ∠⋂"
            ]
            if bad:
                print("  PROBLEM:", bad)


DRAFTS: dict[str, list[str]] = {
    "A filled": [
        "                        ▄▄▄▄▄▄",
        "                      ▄█▀    ▀█▄",
        "                     █▀  •     █▙",
        "                ▄▄▄▄██         ██",
        "              ▄█▀   ██▄▄▄▄▄▄▄▄█▀",
        "             ██  ░  █         ██",
        "             ██ ▒▓█ █        ██",
        "              ▀█▄ █ █       ██",
        "                ▀██  █     ██",
        "                  ▀█  ▀▄▄▄█▀",
        "                   ██   ██",
        "                  ▄██▄ ▄██▄",
        "                 ▔▔▔▔▔▔▔▔▔▔",
    ],
    "B outline": [
        "                         ╭─────╮",
        "                       ╭─╯     ╰╮",
        "                      ╱  •      │",
        "               ╭─────╯╲        ╱",
        "              ╱ ╱╲     ╲      ╱╲",
        "             │ ╱  ╲     │    ╱  │",
        "             │╱    ╲    │   ╱   ╰╮",
        "              ╲     ╲   │  ╱    ╱",
        "               ╲     ╲  │ ╱   ╱",
        "                ╰──────╲│╱───╯",
        "                   │ │   │ │",
        "                  ─┴─┴───┴─┴─",
    ],
    "C raven": [
        "                          ▄▄▄▄▄▄▖",
        "                        ▄███████▙",
        "                   ▄▄▄██ ●  █████",
        "                 ▄██████████████▀",
        "               ▄████████████████▙",
        "              ██░▒▓██████████████",
        "              ▀█████████████████▀",
        "                ▀██████████████",
        "                  ▀▀██▀▀▀██▀▀ ▀▄",
        "                    ██   ██    ▀▙",
        "                   ▄██▄ ▄██▄",
        "               ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁",
    ],
    "D original pose": [
        "                          ▄▄▄▄▄",
        "                        ▄▀     ▀▄",
        "                   ◄═══█  •     █",
        "              ▄▄▄▄╱    █▄      █",
        "             █ ░▒▓╲    █  ▓▓   █▙",
        "             ▀█▄▄▄█    █   ▓▓  ██",
        "               ▀██     █    ▓ ▄█▀",
        "                 ▀▄    █▄▄▄▄██▀",
        "                  ██      ██",
        "                 ▄██▄    ▄██▄",
        "              ▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔",
    ],
}


if __name__ == "__main__":
    for title, lines in DRAFTS.items():
        show(title, lines)
