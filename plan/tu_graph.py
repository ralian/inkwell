"""Emit a Graphviz DOT dependency graph of translation units.

A component is a translation unit: foo.c plus its companion foo.h (if any).
An edge A -> B means A.c or A.h directly #includes B.h (or B.c), where B is
itself a translation unit. Headers with no companion .c (umbrella/glue headers
such as git-compat-util.h or libgit2's common.h) are not nodes and are not
followed, so edges reflect direct dependencies only.

Nodes are clustered by the directory they live in.
"""

import argparse
import os
import re
import sys
from collections import defaultdict

INCLUDE_RE = re.compile(r'^\s*#\s*include\s*[<"]([^">]+)[">]', re.MULTILINE)


def parse_args():
    p = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    p.add_argument("root", help="project root (paths in the graph are relative to it)")
    p.add_argument(
        "--src",
        action="append",
        default=[],
        help="source directory to scan, relative to root (repeatable; default: root)",
    )
    p.add_argument(
        "-I",
        dest="incdirs",
        action="append",
        default=[],
        help="include search directory, relative to root (repeatable)",
    )
    p.add_argument(
        "--exclude",
        action="append",
        default=[],
        help="path prefix, relative to root, to skip (repeatable)",
    )
    p.add_argument(
        "--only",
        action="append",
        default=[],
        help="keep only these component ids or path prefixes "
        "(repeatable; default: every scanned component)",
    )
    p.add_argument("--name", default="tu_graph", help="graph name")
    p.add_argument("-o", "--output", help="output file (default: stdout)")
    return p.parse_args()


def scan(root, srcs, excludes):
    """Return {component_id: [file paths]} for every .c/.h under srcs."""
    files = defaultdict(list)
    for src in srcs or ["."]:
        for dirpath, dirnames, filenames in os.walk(os.path.join(root, src)):
            rel_dir = os.path.relpath(dirpath, root)
            dirnames[:] = sorted(
                d
                for d in dirnames
                if not d.startswith(".")
                and not excluded(os.path.normpath(os.path.join(rel_dir, d)), excludes)
            )
            for f in filenames:
                if not f.endswith((".c", ".h")):
                    continue
                rel = os.path.normpath(os.path.join(rel_dir, f))
                if excluded(rel, excludes):
                    continue
                files[rel[:-2]].append(rel)
    # A component exists only if it has a .c file.
    return {
        cid: sorted(fs)
        for cid, fs in files.items()
        if any(f.endswith(".c") for f in fs)
    }


def excluded(rel, excludes):
    stem = rel[:-2] if rel.endswith((".c", ".h")) else rel
    for e in excludes:
        e = e.rstrip("/")
        if rel == e or stem == e or rel.startswith(e + "/") or stem.startswith(e + "/"):
            return True
    return False


def selected(cid, only):
    if not only:
        return True
    return any(cid == o or cid.startswith(o.rstrip("/") + "/") for o in only)


def resolve(root, including_file, inc, incdirs):
    """Resolve an include to a path relative to root, or None."""
    for base in [os.path.dirname(including_file)] + incdirs:
        cand = os.path.normpath(os.path.join(base, inc))
        if os.path.isfile(os.path.join(root, cand)):
            return cand
    return None


def main():
    a = parse_args()
    root = os.path.abspath(a.root)
    comps = scan(root, a.src, a.exclude)
    if a.only:
        comps = {cid: fs for cid, fs in comps.items() if selected(cid, a.only)}

    edges = set()
    for cid, fs in comps.items():
        for f in fs:
            with open(os.path.join(root, f), encoding="utf-8", errors="replace") as fh:
                text = fh.read()
            for inc in INCLUDE_RE.findall(text):
                target = resolve(root, f, inc, a.incdirs)
                if target is None:
                    continue
                tid = target[:-2]
                if tid != cid and tid in comps:
                    edges.add((cid, tid))

    by_dir = defaultdict(list)
    for cid in comps:
        by_dir[os.path.dirname(cid) or "."].append(cid)

    def q(s):
        return '"' + s.replace('"', '\\"') + '"'

    out = [
        f"digraph {q(a.name)} {{",
        "  rankdir=LR;",
        '  node [shape=box, fontname="Helvetica", fontsize=10];',
        "",
    ]
    for i, d in enumerate(sorted(by_dir)):
        out.append(f"  subgraph cluster_{i} {{")
        out.append(f"    label={q(d)};")
        for cid in sorted(by_dir[d]):
            out.append(f"    {q(cid)} [label={q(os.path.basename(cid))}];")
        out.append("  }")
    out.append("")
    for s, t in sorted(edges):
        out.append(f"  {q(s)} -> {q(t)};")
    out.append("}")

    text = "\n".join(out) + "\n"
    if a.output:
        os.makedirs(os.path.dirname(os.path.abspath(a.output)), exist_ok=True)
        with open(a.output, "w") as fh:
            fh.write(text)
    else:
        sys.stdout.write(text)
    print(f"{a.name}: {len(comps)} components, {len(edges)} edges", file=sys.stderr)


if __name__ == "__main__":
    main()
