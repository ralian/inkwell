"""Emit graphs/webserver.dot: smart-HTTP and same-layer web protocol units.

These components are reimplemented in Python. Pack streaming (pkt-line,
sideband, smart protocol, pack transfer) stays in the git and libgit2 graphs.
"""

import argparse
import os
import sys
from collections import defaultdict

from inkwell.tu_graph import INCLUDE_RE, resolve, scan

GIT_EXCLUDES = [
    "t",
    "contrib",
    "oss-fuzz",
    "compat",
    "Documentation",
    "tools",
    "compiler-tricks",
    "builtin",
    "common-main.c",
    "common-main.h",
    "daemon.c",
    "daemon.h",
    "git.c",
    "git.h",
    "imap-send.c",
    "imap-send.h",
    "scalar.c",
    "scalar.h",
    "shell.c",
    "shell.h",
]
GIT_COMPONENTS = [
    "credential",
    "http",
    "http-backend",
    "http-fetch",
    "http-push",
    "http-walker",
    "remote-curl",
    "walker",
]
LIBGIT2_EXCLUDES = ["src/cli"]
LIBGIT2_COMPONENTS = [
    "src/libgit2/streams/mbedtls",
    "src/libgit2/streams/openssl",
    "src/libgit2/streams/openssl_dynamic",
    "src/libgit2/streams/openssl_legacy",
    "src/libgit2/streams/schannel",
    "src/libgit2/streams/stransport",
    "src/libgit2/streams/tls",
    "src/libgit2/transports/auth",
    "src/libgit2/transports/auth_gssapi",
    "src/libgit2/transports/auth_ntlmclient",
    "src/libgit2/transports/auth_sspi",
    "src/libgit2/transports/http",
    "src/libgit2/transports/httpclient",
    "src/libgit2/transports/httpparser",
    "src/libgit2/transports/winhttp",
]


def project_graph(root, srcs, excludes, incdirs, keep):
    comps = scan(root, srcs, excludes)
    comps = {cid: fs for cid, fs in comps.items() if cid in keep}
    missing = [cid for cid in keep if cid not in comps]
    if missing:
        raise SystemExit(f"{root}: missing webserver components: {', '.join(missing)}")
    edges = set()
    for cid, fs in comps.items():
        for f in fs:
            with open(os.path.join(root, f), encoding="utf-8", errors="replace") as fh:
                text = fh.read()
            for inc in INCLUDE_RE.findall(text):
                target = resolve(root, f, inc, incdirs)
                if target is None:
                    continue
                tid = target[:-2]
                if tid != cid and tid in comps:
                    edges.add((cid, tid))
    return comps, edges


def write_dot(path, nodes, edges):
    by_dir = defaultdict(list)
    for cid in nodes:
        by_dir[os.path.dirname(cid) or "."].append(cid)

    def q(s):
        return '"' + s.replace('"', '\\"') + '"'

    out = [
        'digraph "webserver" {',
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
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w") as fh:
        fh.write(text)
    print(f"webserver: {len(nodes)} components, {len(edges)} edges", file=sys.stderr)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("-o", "--output", default="graphs/webserver.dot")
    a = p.parse_args()

    git_comps, git_edges = project_graph(
        "git", ["."], GIT_EXCLUDES, ["."], set(GIT_COMPONENTS)
    )
    lib_comps, lib_edges = project_graph(
        "libgit2",
        ["src"],
        LIBGIT2_EXCLUDES,
        ["src/libgit2", "src/util", "include"],
        set(LIBGIT2_COMPONENTS),
    )

    nodes = {f"git/{cid}" for cid in git_comps} | {
        f"libgit2/{cid}" for cid in lib_comps
    }
    edges = {(f"git/{s}", f"git/{t}") for s, t in git_edges} | {
        (f"libgit2/{s}", f"libgit2/{t}") for s, t in lib_edges
    }
    write_dot(a.output, nodes, edges)


if __name__ == "__main__":
    main()
