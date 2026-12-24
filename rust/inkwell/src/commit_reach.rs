//! Walking history, from `commit.c` and `commit-reach.c`.
//!
//! Each walk has its own [`CommitTable`]; see `docs/departures/caching.md`.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io;

use crate::hash::ObjectId;
use crate::object::Commit;
use crate::odb::{ObjectStore, ObjectType};

/// A commit's position in one table. Meaningless in any other table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitIndex(usize);

/// The commits that one walk has seen, each with marks of type `M`.
pub struct CommitTable<'a, M> {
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

#[derive(Clone)]
struct Links {
    parents: Vec<CommitIndex>,
    date: u64,
}

impl<'a, M: Default> CommitTable<'a, M> {
    /// An empty table.
    ///
    /// * `shallow`: commits that are taken to have no parents.
    pub fn new(shallow: &'a HashSet<ObjectId>) -> Self {
        Self {
            shallow,
            positions: HashMap::new(),
            nodes: Vec::new(),
        }
    }

    /// `lookup_commit`: the position of a commit, which is not read yet.
    ///
    /// * `oid`: the commit's ID.
    pub fn index(&mut self, oid: ObjectId) -> CommitIndex {
        let nodes = &mut self.nodes;
        *self.positions.entry(oid).or_insert_with(|| {
            nodes.push(Node {
                oid,
                marks: M::default(),
                links: None,
            });
            CommitIndex(nodes.len() - 1)
        })
    }

    /// The commit's ID.
    ///
    /// * `index`: its position.
    pub fn oid(&self, index: CommitIndex) -> ObjectId {
        self.nodes[index.0].oid
    }

    /// The commit's marks.
    ///
    /// * `index`: its position.
    pub fn marks(&mut self, index: CommitIndex) -> &mut M {
        &mut self.nodes[index.0].marks
    }

    /// `repo_parse_commit`: read the commit if that has not happened, and
    /// return its date. `None` if it is not stored, or is not a commit.
    ///
    /// * `store`: the object store.
    /// * `index`: the commit's position.
    #[maybe_async::maybe_async]
    pub async fn load(
        &mut self,
        store: &impl ObjectStore,
        index: CommitIndex,
    ) -> io::Result<Option<u64>> {
        if let Some(links) = &self.nodes[index.0].links {
            return Ok(Some(links.date));
        }
        let oid = self.oid(index);
        let Some(commit) = read_commit(store, &oid).await? else {
            return Ok(None);
        };
        let date = commit.date();
        let parents = if self.shallow.contains(&oid) {
            Vec::new()
        } else {
            commit.parents.into_iter().map(|p| self.index(p)).collect()
        };
        self.nodes[index.0].links = Some(Links { parents, date });
        Ok(Some(date))
    }

    /// The parents of a commit, or nothing if it was not read.
    ///
    /// * `index`: its position.
    pub fn parents(&self, index: CommitIndex) -> Vec<CommitIndex> {
        let links = self.nodes[index.0].links.as_ref();
        links.map_or(Vec::new(), |links| links.parents.clone())
    }
}

/// `prio_queue` with `compare_commits_by_commit_date`: newer commits come
/// first, and those of the same date in the order they were added.
#[derive(Default)]
pub struct DateQueue {
    heap: BinaryHeap<(u64, Reverse<usize>, CommitIndex)>,
    added: usize,
}

impl DateQueue {
    /// Add a commit.
    ///
    /// * `date`: when it was committed.
    /// * `index`: its position in the walk's table.
    pub fn push(&mut self, date: u64, index: CommitIndex) {
        self.heap.push((date, Reverse(self.added), index));
        self.added += 1;
    }

    /// Take the newest commit out.
    pub fn pop(&mut self) -> Option<CommitIndex> {
        self.heap.pop().map(|(_, _, index)| index)
    }

    /// The date of the commit that comes next.
    fn newest(&self) -> Option<u64> {
        self.heap.peek().map(|&(date, _, _)| date)
    }

    /// The commits, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = CommitIndex> {
        self.heap.iter().map(|&(_, _, index)| index)
    }
}

/// `lookup_commit` and `repo_parse_commit`: read a commit. `None` if it is
/// not stored, or is not a commit.
///
/// * `store`: the object store.
/// * `oid`: the commit's ID.
#[maybe_async::maybe_async]
pub async fn read_commit(store: &impl ObjectStore, oid: &ObjectId) -> io::Result<Option<Commit>> {
    match store.read_object(oid).await? {
        Some((ObjectType::Commit, data)) => {
            let commit = Commit::parse(store.hash_algo(), &data);
            let damaged = || {
                let message = format!("bogus commit object {oid}");
                io::Error::new(io::ErrorKind::InvalidData, message)
            };
            commit.ok_or_else(damaged).map(Some)
        }
        _ => Ok(None),
    }
}

/// The marks of [`paint_down_to_common`].
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Paint {
    /// `PARENT1`: reachable from the first commit.
    one: bool,
    /// `PARENT2`: reachable from one of the others.
    two: bool,
    /// `STALE`: below a common ancestor that was found.
    stale: bool,
    /// `RESULT`.
    result: bool,
}

impl Paint {
    fn contains(self, other: Self) -> bool {
        self.one >= other.one && self.two >= other.two && self.stale >= other.stale
    }

    fn add(&mut self, other: Self) {
        self.one |= other.one;
        self.two |= other.two;
        self.stale |= other.stale;
    }
}

/// `paint_down_to_common`: mark what is reachable from `one` and from
/// `twos`, until only commits below common ancestors are left. Returns the
/// common ancestors, some of which can be stale.
#[maybe_async::maybe_async]
async fn paint_down_to_common(
    store: &impl ObjectStore,
    table: &mut CommitTable<'_, Paint>,
    one: CommitIndex,
    twos: &[CommitIndex],
) -> io::Result<Vec<CommitIndex>> {
    let (mut queue, mut results) = (DateQueue::default(), Vec::new());
    let first = Paint {
        one: true,
        ..Paint::default()
    };
    let second = Paint {
        two: true,
        ..Paint::default()
    };
    let starts = twos.iter().map(|&two| (two, second));
    for (index, paint) in std::iter::once((one, first)).chain(starts) {
        table.marks(index).add(paint);
        queue.push(load(store, table, index).await?, index);
    }
    while queue.iter().any(|index| !table.marks(index).stale) {
        let Some(index) = queue.pop() else { break };
        let marks = table.marks(index);
        let mut paint = *marks;
        if paint.one && paint.two && !paint.stale {
            if !marks.result {
                marks.result = true;
                results.push(index);
            }
            paint.stale = true;
        }
        for parent in table.parents(index) {
            if table.marks(parent).contains(paint) {
                continue;
            }
            let date = load(store, table, parent).await?;
            table.marks(parent).add(paint);
            queue.push(date, parent);
        }
    }
    Ok(results)
}

/// Read a commit that has to exist.
#[maybe_async::maybe_async]
async fn load(
    store: &impl ObjectStore,
    table: &mut CommitTable<'_, Paint>,
    index: CommitIndex,
) -> io::Result<u64> {
    let missing = |oid| {
        let message = format!("could not parse commit {oid}");
        io::Error::new(io::ErrorKind::NotFound, message)
    };
    let date = table.load(store, index).await?;
    date.ok_or_else(|| missing(table.oid(index)))
}

/// `repo_get_merge_bases`: the best common ancestors of two commits, newest
/// first. Empty if their histories have nothing in common.
///
/// * `store`: the object store.
/// * `shallow`: commits that are taken to have no parents.
/// * `one`, `two`: the commits.
///
/// Fails with [`io::ErrorKind::NotFound`] if a commit is not stored.
#[maybe_async::maybe_async]
pub async fn merge_bases(
    store: &impl ObjectStore,
    shallow: &HashSet<ObjectId>,
    one: &ObjectId,
    two: &ObjectId,
) -> io::Result<Vec<ObjectId>> {
    if one == two {
        return Ok(vec![*one]);
    }
    let mut table = CommitTable::new(shallow);
    let (first, second) = (table.index(*one), table.index(*two));
    let found = paint_down_to_common(store, &mut table, first, &[second]).await?;
    let mut bases = Vec::new();
    for index in found {
        if !table.marks(index).stale {
            let date = load(store, &mut table, index).await?;
            bases.push((date, table.oid(index)));
        }
    }
    // `remove_redundant_no_gen`: dates that are wrong can hide that one is
    // an ancestor of another.
    let mut redundant = HashSet::new();
    for (n, (_, base)) in bases.iter().enumerate() {
        let others = || bases.iter().map(|(_, other)| *other);
        let others: Vec<_> = others()
            .enumerate()
            .filter(|(m, other)| *m != n && !redundant.contains(other))
            .map(|(_, other)| other)
            .collect();
        if others.is_empty() || redundant.contains(base) {
            continue;
        }
        let mut table = CommitTable::new(shallow);
        let one = table.index(*base);
        let twos: Vec<_> = others.into_iter().map(|oid| table.index(oid)).collect();
        paint_down_to_common(store, &mut table, one, &twos).await?;
        if table.marks(one).two {
            redundant.insert(*base);
        }
        for two in twos {
            if table.marks(two).one {
                redundant.insert(table.oid(two));
            }
        }
    }
    bases.retain(|(_, oid)| !redundant.contains(oid));
    bases.sort_by_key(|&(date, _)| Reverse(date));
    Ok(bases.into_iter().map(|(_, oid)| oid).collect())
}

/// The marks of [`only_reachable_from`].
#[derive(Default)]
struct Limit {
    seen: bool,
    /// `UNINTERESTING`
    excluded: bool,
}

/// `limit_list`: the commits that can be reached from one commit but not from
/// others, newest first.
///
/// * `store`: the object store.
/// * `shallow`: commits that are taken to have no parents.
/// * `tip`: the commit to start from.
/// * `others`: the commits that exclude what they reach.
///
/// Fails with [`io::ErrorKind::NotFound`] if a commit that is not excluded is
/// not stored. As in git, dates that are very wrong can lead to commits too
/// many.
#[maybe_async::maybe_async]
pub async fn only_reachable_from(
    store: &impl ObjectStore,
    shallow: &HashSet<ObjectId>,
    tip: &ObjectId,
    others: &[ObjectId],
) -> io::Result<Vec<ObjectId>> {
    // How many commits to look at after nothing interesting seems to be left.
    const SLOP: usize = 5;
    let mut table: CommitTable<Limit> = CommitTable::new(shallow);
    let mut queue = DateQueue::default();
    for (oid, excluded) in others.iter().map(|oid| (oid, true)).chain([(tip, false)]) {
        let index = table.index(*oid);
        table.marks(index).excluded |= excluded;
        if std::mem::replace(&mut table.marks(index).seen, true) {
            continue;
        }
        if let Some(date) = table.load(store, index).await? {
            queue.push(date, index);
        }
    }
    let mut found = Vec::new();
    let mut last_date = u64::MAX;
    let mut slop = SLOP;
    while let Some(index) = queue.pop() {
        let excluded = table.marks(index).excluded;
        let date = table.load(store, index).await?.unwrap_or_default();
        if excluded {
            exclude_parents(&mut table, index);
        }
        for parent in table.parents(index) {
            if std::mem::replace(&mut table.marks(parent).seen, true) {
                continue;
            }
            match table.load(store, parent).await? {
                Some(date) => queue.push(date, parent),
                None if excluded => {}
                None => {
                    let message = format!("could not parse commit {}", table.oid(parent));
                    return Err(io::Error::new(io::ErrorKind::NotFound, message));
                }
            }
        }
        if !excluded {
            last_date = date;
            found.push(index);
            continue;
        }
        // `still_interesting`
        let is_interesting = queue.iter().any(|index| !table.marks(index).excluded);
        slop = match is_interesting || last_date <= queue.newest().unwrap_or(0) {
            true => SLOP,
            false => slop - 1,
        };
        if slop == 0 {
            break;
        }
    }
    found.retain(|&index| !table.marks(index).excluded);
    Ok(found.into_iter().map(|index| table.oid(index)).collect())
}

/// `mark_parents_uninteresting`, as far as the commits have been read.
fn exclude_parents(table: &mut CommitTable<'_, Limit>, index: CommitIndex) {
    let mut left = table.parents(index);
    while let Some(index) = left.pop() {
        if !std::mem::replace(&mut table.marks(index).excluded, true) {
            left.extend(table.parents(index));
        }
    }
}
