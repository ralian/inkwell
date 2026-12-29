from __future__ import annotations

from pathlib import Path

ARTS = {
    "original": Path("bird_terminal_art.txt").read_text(encoding="utf-8"),
    "polish_a": """
                        ▗▄▄▄▄▄▖
                     ▄██████████▄
                ▄▄▄███  •   █████
              ▀▀▀████████████████▀
            ▄██░▒████████████████▄
            ██░▒▓█████████████████
            ▀█▒▓█████████████████▀
              ▀██████████████████▀▄
                ▀▀████████████▀▀  ▀
                   ██      ██
                  ▄██▄    ▄██▄
              ▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
""",
    "polish_b": """
                        ▗▄▄▄▄▄▖
                     ▄██████████▄
                ▄▄▄███  •   █████
              ▀▀▀████████████████▀
           ▄██▀▀████████████████
           ██▓░▒█████████████████
           ▀██▄▄████████████████▀▄
             ▀██████████████████▀ ▀
                ▀▀████████████▀▀
                   ██      ██
                  ▄██▄    ▄██▄
              ▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
""",
}


def html_page() -> str:
    blocks = []
    for name, art in ARTS.items():
        escaped = (
            art.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
        )
        blocks.append(
            f"<h2>{name}</h2>"
            f"<pre class='cascadia'>{escaped}</pre>"
            f"<pre class='consolas'>{escaped}</pre>"
        )
    body = "\n".join(blocks)
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Bird art render</title>
  <link rel="stylesheet" href="_art_render.css">
</head>
<body>
  <h1>Cascadia Mono then Consolas</h1>
  {body}
</body>
</html>
"""


if __name__ == "__main__":
    Path("_art_render.html").write_text(html_page(), encoding="utf-8")
    Path("_art_render.css").write_text(
        """
body { background: #0c0c0c; color: #cccccc; margin: 24px; }
h1, h2 { font-family: sans-serif; color: #ffffff; }
pre { font-size: 22px; line-height: 1.05; background: #111; padding: 16px; }
.cascadia { font-family: "Cascadia Mono", "Cascadia Code", monospace; }
.consolas { font-family: Consolas, monospace; }
""".strip()
        + "\n",
        encoding="utf-8",
    )
    print("wrote _art_render.html")
