# Caching: owned values, one table per walk

Status: **implemented** for merge bases, the first walk that was ported: parsed
values are in `rust/inkwell/src/object.rs`, the table in `commit_reach.rs`. It
applies to every component that parses commits, trees or tags.

Git keeps every object it has parsed in one table per repository and marks
them there while it walks history. `inkwell` does not port that table:

- Parsing an object returns a **value that the caller owns**.
- Each history walk has **its own table** of the commits it has seen, with its
  marks. The table is dropped with the walk.
- Nothing is cached per repository or process. A cache of object contents may
  be added later, inside the object store.

## What git does

`struct parsed_object_pool` (`git/object.h`) maps an ID to one
`struct object`, which stays allocated while the repository is open. It
serves four purposes:

| Purpose | In git | In `inkwell` |
|---|---|---|
| Parse once | the `parsed` bit; `parse_commit` returns early | once per walk |
| Identity: one pointer per object | `lookup_commit`, compared with `==` | an index into the walk's table, or the `ObjectId` |
| Marks | `flags`, 29 bits shared by all algorithms | a type that each algorithm defines |
| Extra data per commit | `commit-slab.h`, indexed by `commit->index` | a `Vec` with the same index as the table |

## Why not the same

- **The marks are shared.** `object.h` has a chart, kept by hand, of which file
  uses which bits, and some uses overlap: `commit-reach.c` and `upload-pack.c`
  both use bits 16 to 19. An algorithm has to clear its marks when it is done,
  and one that runs inside another must use different bits.
- **Walks change the commits.** `rewrite_parents` in `revision.c` edits
  `commit->parents` in place, so later users of the commit see the simplified
  history.
- **Memory only grows.** That suits a command that exits, not a library in a
  long-running process.
- **It is shared mutable state.** In Rust it would need locks or `unsafe`, and
  Python would see objects that change under it.

libgit2 has the same split: `git_commit` holds its own data, and each
`git_revwalk` has a private map of `git_commit_list_node`s with their marks.

## Design

Fields are added when an algorithm needs them.

### Parsed values

```rust
pub struct Commit {
    pub tree: ObjectId,
    pub parents: Vec<ObjectId>,
    pub author: Vec<u8>,
    pub committer: Vec<u8>,
    pub message: Vec<u8>,
}
```

- `Commit`, `Tag` and the entries of a tree are parsed from the bytes that
  `read_object` returns. Only `TreeEntry` borrows its name from them. They refer to other objects by ID, never by pointer.
- They hold what is stored in the object. Grafts and shallow boundaries, which
  git applies while parsing, are applied by the walk.
- They have no marks and do not change, so they can be sent between threads
  and handed to Python.

### The walk's table

```rust
/// A commit's position in one table. Meaningless in any other table.
pub struct CommitIndex(usize);

pub struct CommitTable<'a, M> {
    /// The commits whose parents are left out.
    shallow: &'a HashSet<ObjectId>,
    positions: HashMap<ObjectId, CommitIndex>,
    nodes: Vec<Node<M>>,
}

struct Node<M> {
    oid: ObjectId,
    marks: M,
    /// `None` until the commit is read.
    links: Option<Links>,
}

struct Links {
    parents: Vec<CommitIndex>,
    date: u64,
}
```

- **Looking up an ID** adds a node without reading the commit, as
  `lookup_commit` does. Reading it fills `links` and adds its parents.
- **A node does not hold a `Commit`.** Walking needs only parents and
  date (and the tree, once a walk lists objects), which can also come from a commit-graph file without reading the
  object. Messages are read again when they are shown.
- **`M` belongs to the algorithm.** Finding merge bases needs its five marks
  (`PARENT1`, `PARENT2`, `STALE`, `RESULT`, `ENQUEUED`) and no others.
- **Rewriting parents** changes `links` in this table only.
- **Other data per commit**, such as in-degrees, is a `Vec` indexed by
  `CommitIndex`. This replaces `commit-slab.h`.
- **Trees and blobs**, for walks that list objects, are marked in a map by
  `ObjectId` that also belongs to the walk.

## Rules for ported code

1. No global or per-repository table of parsed objects.
2. A function that walks history creates its table, or takes `&mut` to one if
   its caller needs the marks afterwards.
3. Where git leaves marks on objects for another function to find, pass a set
   of IDs or the table explicitly. When porting a function, look for flags
   that it reads but does not set.
4. A walk inside another walk uses its own table.
5. No code to clear marks: drop the table.

## What it costs

- **Commits are read again by each walk.** Git reads all 83,187 commits
  reachable from `HEAD` in its own repository in about 0.6 seconds without a
  commit-graph (`git -c core.commitGraph=false rev-list --count HEAD`,
  measured in December 2026). That is git's time, not ours. An operation that
  runs many small walks is the case to watch.
- **The code no longer lines up with git's.** `commit-reach.c` and
  `revision.c` have to be restructured, which makes upstream changes harder to
  follow. Tests must compare results with git's, as there is less to compare
  in the source.
- **Marks passed between functions become parameters**, and missing one gives
  a wrong result, not a compile error. Rule 3 is there for this.

## If it is too slow

Measure first. Then, in this order:

1. Port the commit-graph file, which avoids inflating and parsing commits.
2. Cache delta bases or object contents inside `FileStore`, with a size limit.
   Callers do not change.
3. Let a caller that runs many walks keep the links between them in a value it
   owns, with separate marks for each walk.

A table shared by the whole repository is not on this list.
