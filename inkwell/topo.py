"""Topological ordering of a translation-unit graph produced by inkwell.tu_graph.

Edges A -> B mean "A depends on B". Cycles are collapsed into strongly
connected components (SCCs), which must be converted together. Each SCC is
assigned a level: level 0 depends on nothing else in the graph, and level N
depends only on components at levels < N. Converting level by level, lowest
first, means every component's dependencies are already done.
"""

import re
from collections import defaultdict

NODE_RE = re.compile(r'^\s*"([^"]+)" \[label=')
EDGE_RE = re.compile(r'^\s*"([^"]+)" -> "([^"]+)";')


def read_dot(path):
    """Return (nodes, edges) from a DOT file written by inkwell.tu_graph."""
    nodes, edges = set(), set()
    with open(path) as fh:
        for line in fh:
            if m := EDGE_RE.match(line):
                edges.add((m[1], m[2]))
            elif m := NODE_RE.match(line):
                nodes.add(m[1])
    return nodes, edges


def sccs(nodes, edges):
    """Tarjan's algorithm (iterative). Returns a list of SCCs (sorted lists)."""
    succ = defaultdict(list)
    for a, b in edges:
        succ[a].append(b)
    index, low, on_stack, stack, out = {}, {}, set(), [], []
    counter = 0
    for root in sorted(nodes):
        if root in index:
            continue
        work = [(root, iter(sorted(succ[root])))]
        index[root] = low[root] = counter
        counter += 1
        stack.append(root)
        on_stack.add(root)
        while work:
            v, it = work[-1]
            for w in it:
                if w not in index:
                    index[w] = low[w] = counter
                    counter += 1
                    stack.append(w)
                    on_stack.add(w)
                    work.append((w, iter(sorted(succ[w]))))
                    break
                if w in on_stack:
                    low[v] = min(low[v], index[w])
            else:
                work.pop()
                if work:
                    low[work[-1][0]] = min(low[work[-1][0]], low[v])
                if low[v] == index[v]:
                    comp = []
                    while True:
                        w = stack.pop()
                        on_stack.discard(w)
                        comp.append(w)
                        if w == v:
                            break
                    out.append(sorted(comp))
    return out


def levels(nodes, edges):
    """Return a list of levels; each level is a list of SCCs (sorted lists)."""
    comps = sccs(nodes, edges)
    comp_of = {n: i for i, c in enumerate(comps) for n in c}
    deps = defaultdict(set)
    for a, b in edges:
        if comp_of[a] != comp_of[b]:
            deps[comp_of[a]].add(comp_of[b])
    # Tarjan emits SCCs in reverse topological order: dependencies first.
    level = {}
    for i in range(len(comps)):
        level[i] = 1 + max((level[d] for d in deps[i]), default=-1)
    by_level = defaultdict(list)
    for i, c in enumerate(comps):
        by_level[level[i]].append(c)
    return [sorted(by_level[k]) for k in sorted(by_level)], comps, deps, comp_of
