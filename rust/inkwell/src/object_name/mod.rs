//! The names of objects, from git's `object-name.c`: `HEAD~2`,
//! `v1.0^{tree}`, `main@{yesterday}`, `1a2b3c4`, `:/fix`, `HEAD:src/main.rs`.
//!
//! [`Names`] resolves them, in a [`Repository`] and with the
//! [`NameSettings`] that the caller read from the configuration. It also
//! shortens IDs and the names of refs. `gitrevisions(7)` describes the names.
//! `plan/object-name.md` lists what is ported and where it differs from git.

mod branch;
mod error;
mod path;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::io;

use regex::bytes::RegexBuilder;

use crate::commit_reach::{self, read_commit};
use crate::config::{ConfigEntry, ConfigError, split_key};
use crate::date::{DateFormat, approxidate, show_date};
use crate::hash::{HashAlgo, ObjectId};
use crate::object::{Commit, Tag, date_of};
use crate::odb::{ObjectStore, ObjectType, OidPrefix, common_digits};
use crate::parse;
use crate::read_cache::IndexState;
use crate::refs::{NameRules, RefStore, RefValue, ReflogEntry, check_refname_format, resolve_ref};
use crate::repository::Repository;
use crate::tracking::Tracking;

pub use branch::{BranchKinds, Interpreted, RefMatch, tag_ref};
pub use error::{Candidate, NameError, NameWarning};

/// `MINIMUM_ABBREV`: the fewest digits of a short ID.
pub const MIN_ABBREV: usize = 4;
/// `FALLBACK_DEFAULT_ABBREV`.
const DEFAULT_ABBREV: usize = 7;
/// Larger numbers in `@{…}` are times, not positions in the reflog.
const FIRST_TIME: u64 = 100_000_000;

/// `GET_OID_DISAMBIGUATORS`: what kind of object is expected. It only helps
/// to choose between objects whose IDs start alike; the result can be of
/// another type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Expect {
    /// `GET_OID_COMMIT`.
    Commit,
    /// `GET_OID_COMMITTISH`: a commit, or a tag of one.
    Committish,
    /// `GET_OID_TREE`.
    Tree,
    /// `GET_OID_TREEISH`: a tree or a commit, or a tag of one.
    Treeish,
    /// `GET_OID_BLOB`.
    Blob,
}

/// The settings that names depend on.
#[derive(Clone, Debug)]
pub struct NameSettings {
    /// The upstream branches, for `@{upstream}` and `@{push}`.
    pub tracking: Tracking,
    /// `core.warnAmbiguousRefs`: look for other refs of the same name. This
    /// reads up to six refs for each name, also for whole IDs.
    pub warn_ambiguous_refs: bool,
    /// `core.disambiguate`: what to expect if the caller expects nothing.
    pub disambiguate: Option<Expect>,
    /// `core.abbrev`: the fewest digits for [`Names::abbreviate`]. `None`
    /// depends on the number of objects.
    pub abbrev: Option<usize>,
}

impl Default for NameSettings {
    fn default() -> Self {
        Self {
            tracking: Tracking::default(),
            warn_ambiguous_refs: true,
            disambiguate: None,
            abbrev: None,
        }
    }
}

impl NameSettings {
    /// Take the settings that matter from a configuration.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `entries`: all settings, in the order git reads them. Others are
    ///   ignored.
    pub fn from_config(algo: HashAlgo, entries: &[ConfigEntry]) -> Result<Self, ConfigError> {
        let mut settings = Self {
            tracking: Tracking::from_config(algo, entries)?,
            ..Self::default()
        };
        for (key, value) in entries {
            let Some((section, None, name)) = split_key(key) else {
                continue;
            };
            if section != b"core" {
                continue;
            }
            let bad = |reason| ConfigError {
                key: key.clone(),
                reason,
            };
            let value = value.as_deref();
            match name.as_slice() {
                b"warnambiguousrefs" => {
                    let value = parse::maybe_bool(value).ok_or("must be a boolean");
                    settings.warn_ambiguous_refs = value.map_err(bad)?;
                }
                b"disambiguate" => {
                    let name = value.unwrap_or_default().to_ascii_lowercase();
                    settings.disambiguate = match name.as_slice() {
                        b"none" => None,
                        b"commit" => Some(Expect::Commit),
                        b"committish" => Some(Expect::Committish),
                        b"tree" => Some(Expect::Tree),
                        b"treeish" => Some(Expect::Treeish),
                        b"blob" => Some(Expect::Blob),
                        _ => return Err(bad("unknown type of object")),
                    };
                }
                b"abbrev" => {
                    let text = value.ok_or("the value is missing").map_err(bad)?;
                    settings.abbrev = if text.eq_ignore_ascii_case(b"auto") {
                        None
                    } else if parse::maybe_bool_text(Some(text)) == Some(false) {
                        Some(algo.hexsz())
                    } else {
                        let len = parse::int(text).ok().map(usize::try_from);
                        let len = len.and_then(Result::ok).filter(|&len| len >= MIN_ABBREV);
                        Some(len.ok_or("the length is out of range").map_err(bad)?)
                    };
                }
                _ => {}
            }
        }
        Ok(settings)
    }
}

/// How to resolve a name: the other flags of `get_oid_with_context`.
#[derive(Clone, Debug, Default)]
pub struct ResolveOptions {
    /// What to prefer if a short ID is ambiguous.
    pub expect: Option<Expect>,
    /// `GET_OID_FOLLOW_SYMLINKS`: in `<rev>:<path>`, follow symbolic links
    /// inside the tree.
    pub follow_symlinks: bool,
    /// `GET_OID_REQUIRE_PATH`: only accept names with a path.
    pub require_path: bool,
    /// `GET_OID_GENTLY`: fail if a reflog does not go back to the time in
    /// `@{…}`, instead of using its oldest value with a warning.
    pub within_reflog: bool,
    /// The current directory, relative to the top of the work tree, for
    /// paths that start with `./` or `../`. `None` if it is not in the work
    /// tree.
    pub prefix: Option<Vec<u8>>,
    /// The current time for `@{yesterday}` and the like, in seconds since
    /// the epoch. `None` asks the system.
    pub now: Option<u64>,
}

/// `struct object_context`: what a name leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The object. A name that is a whole ID is not looked up, so it may
    /// not exist.
    pub oid: ObjectId,
    /// The mode in the tree or index, if the name has a path.
    pub mode: Option<u32>,
    /// The path in the tree or index, if the name has one. Symbolic links
    /// are not followed here.
    pub path: Option<Vec<u8>>,
}

/// Something after a name that leads to another object.
enum Peel<'a> {
    /// `^N`.
    Parent(usize),
    /// `~N`.
    Ancestor(usize),
    /// `^{commit}` and the like.
    Type(ObjectType),
    /// `^{object}`: any object that exists.
    Any,
    /// `^{}`: anything but a tag.
    NotTag,
    /// `^{/text}`.
    Search(&'a [u8]),
}

impl Peel<'_> {
    /// What the name before this should be.
    fn expect(&self) -> Option<Expect> {
        match self {
            Self::Parent(_) | Self::Ancestor(_) | Self::Search(_) => Some(Expect::Committish),
            Self::Type(ObjectType::Commit) => Some(Expect::Committish),
            Self::Type(ObjectType::Tree) => Some(Expect::Treeish),
            Self::Type(_) | Self::Any | Self::NotTag => None,
        }
    }
}

/// Resolves and shortens names in one repository.
///
/// It keeps the index and the list of shallow commits once they are read, so
/// make a new one after they change.
///
/// ```no_run
/// # #[cfg(feature = "sync")]
/// # fn show(repo: &inkwell::repository::Repository) -> Result<(), Box<dyn std::error::Error>> {
/// use inkwell::object_name::{NameSettings, Names, ResolveOptions};
///
/// let settings = NameSettings::default();
/// let mut names = Names::new(repo, &settings);
/// let tree = names.resolve(b"HEAD~2^{tree}", &ResolveOptions::default())?;
/// println!("{}", names.abbreviate(&tree.oid, None)?);
/// for warning in &names.warnings {
///     eprintln!("{warning}");
/// }
/// # Ok(())
/// # }
/// ```
pub struct Names<'a, O, R> {
    repo: &'a Repository<O, R>,
    settings: &'a NameSettings,
    shallow: Option<HashSet<ObjectId>>,
    index: Option<IndexState>,
    /// What git would have printed warnings for so far.
    pub warnings: Vec<NameWarning>,
}

impl<'a, O: ObjectStore, R: RefStore> Names<'a, O, R> {
    /// Nothing is read yet.
    ///
    /// * `repo`: the repository.
    /// * `settings`: the settings that names depend on.
    pub fn new(repo: &'a Repository<O, R>, settings: &'a NameSettings) -> Self {
        Self {
            repo,
            settings,
            shallow: None,
            index: None,
            warnings: Vec::new(),
        }
    }

    fn algo(&self) -> HashAlgo {
        self.repo.hash_algo()
    }

    /// The ID that `text` is, if it is a whole one.
    fn whole_id(&self, text: &[u8]) -> Option<ObjectId> {
        let id = OidPrefix::parse(self.algo(), text)?;
        (id.len() == self.algo().hexsz()).then(|| *id.first())
    }
}

#[maybe_async::maybe_async]
impl<O: ObjectStore, R: RefStore> Names<'_, O, R> {
    /// `get_oid_with_context`: the object that a name means.
    ///
    /// * `name`: any name from `gitrevisions(7)` for a single object.
    /// * `options`: how to resolve it.
    ///
    /// Warnings are added to [`Self::warnings`]. Where git explains a wrong
    /// name (`maybe_die_on_misspelt_object_name`), so does the error.
    pub async fn resolve(
        &mut self,
        name: &[u8],
        options: &ResolveOptions,
    ) -> Result<Resolved, NameError> {
        let missing = |name: &[u8]| NameError::NotFound { name: name.into() };
        let whole = self.object(name, options, options.expect).await;
        if let Ok(Some(oid)) = whole {
            if options.require_path {
                return Err(NameError::PathRequired { name: name.into() });
            }
            return Ok(Resolved {
                oid,
                mode: None,
                path: None,
            });
        }
        if let Some(rest) = name.strip_prefix(b":") {
            if let [b'/', text @ ..] = rest
                && !text.is_empty()
            {
                let oid = self.search_refs(text).await?;
                return Ok(Resolved {
                    oid: oid.ok_or_else(|| missing(name))?,
                    mode: None,
                    path: None,
                });
            }
            return self.in_index(rest, options).await;
        }
        let Some(colon) = path_separator(name) else {
            return Err(whole.err().unwrap_or_else(|| missing(name)));
        };
        let (revision, path) = (&name[..colon], &name[colon + 1..]);
        let tree = self.object(revision, options, Some(Expect::Treeish));
        let tree = tree.await?.ok_or_else(|| missing(revision))?;
        self.in_tree(revision, &tree, path, options).await
    }

    /// `repo_get_oid_mb`: like [`Self::resolve`], and `A...B` is the only
    /// merge base of two commits. An empty side is `HEAD`.
    ///
    /// * `name`: the name.
    /// * `options`: how to resolve it, or both sides of it.
    pub async fn resolve_merge_base(
        &mut self,
        name: &[u8],
        options: &ResolveOptions,
    ) -> Result<ObjectId, NameError> {
        let Some(dots) = name.windows(3).position(|window| window == b"...") else {
            return Ok(self.resolve(name, options).await?.oid);
        };
        let options = ResolveOptions {
            expect: Some(Expect::Committish),
            ..options.clone()
        };
        let mut commits = Vec::new();
        for side in [&name[..dots], &name[dots + 3..]] {
            let side = if side.is_empty() { b"HEAD" } else { side };
            let oid = self.resolve(side, &options).await?.oid;
            commits.push(self.peel(&oid, Some(ObjectType::Commit)).await?);
        }
        let bases = self.merge_bases(&commits[0], &commits[1]).await?;
        match bases.as_slice() {
            [base] => Ok(*base),
            _ => Err(NameError::NoMergeBase {
                name: name.into(),
                count: bases.len(),
            }),
        }
    }

    /// `repo_get_merge_bases`: the best common ancestors of two commits,
    /// newest first.
    ///
    /// * `one`, `two`: the commits.
    pub async fn merge_bases(
        &mut self,
        one: &ObjectId,
        two: &ObjectId,
    ) -> Result<Vec<ObjectId>, NameError> {
        let repo = self.repo;
        let shallow = self.shallow().await?;
        Ok(commit_reach::merge_bases(repo.objects(), shallow, one, two).await?)
    }

    /// `limit_list`: the commits that can be reached from one commit but not
    /// from others, newest first.
    ///
    /// * `tip`: the commit to start from.
    /// * `others`: the commits that exclude what they reach.
    pub async fn only_reachable_from(
        &mut self,
        tip: &ObjectId,
        others: &[ObjectId],
    ) -> Result<Vec<ObjectId>, NameError> {
        let repo = self.repo;
        let shallow = self.shallow().await?;
        Ok(commit_reach::only_reachable_from(repo.objects(), shallow, tip, others).await?)
    }

    /// `repo_peel_to_type`: follow tags, and commits to their trees, until
    /// there is an object of a type.
    ///
    /// * `oid`: where to start.
    /// * `kind`: the type, or `None` for the first object that is not a
    ///   tag, as `^{}` does.
    pub async fn peel(
        &mut self,
        oid: &ObjectId,
        kind: Option<ObjectType>,
    ) -> Result<ObjectId, NameError> {
        let mut oid = *oid;
        loop {
            let missing = || NameError::NotFound {
                name: oid.to_string().into_bytes(),
            };
            let actual = self.repo.objects().object_type(&oid).await?;
            let actual = actual.ok_or_else(missing)?;
            if kind.map_or(actual != ObjectType::Tag, |kind| kind == actual) {
                return Ok(oid);
            }
            oid = match (actual, kind) {
                (ObjectType::Tag, _) => self.tagged(&oid).await?.ok_or_else(missing)?,
                (ObjectType::Commit, _) => {
                    let commit = read_commit(self.repo.objects(), &oid).await?;
                    commit.ok_or_else(missing)?.tree
                }
                (_, expected) => {
                    return Err(NameError::WrongType {
                        oid,
                        expected: expected.unwrap_or(actual),
                        actual,
                    });
                }
            };
        }
    }

    /// The object that a tag points to. `None` if it is not a tag.
    async fn tagged(&self, oid: &ObjectId) -> Result<Option<ObjectId>, NameError> {
        let Some((ObjectType::Tag, data)) = self.repo.objects().read_object(oid).await? else {
            return Ok(None);
        };
        let tag = Tag::parse(self.algo(), &data).ok_or_else(|| {
            let message = format!("bogus tag object {oid}");
            io::Error::new(io::ErrorKind::InvalidData, message)
        })?;
        Ok(Some(tag.object))
    }

    /// `lookup_commit_reference`: a commit, or the one that a tag leads to.
    /// `None` if there is neither.
    async fn commit(&self, oid: &ObjectId) -> Result<Option<(ObjectId, Commit)>, NameError> {
        let mut oid = *oid;
        while let Some(object) = self.tagged(&oid).await? {
            oid = object;
        }
        let commit = read_commit(self.repo.objects(), &oid).await?;
        Ok(commit.map(|commit| (oid, commit)))
    }

    /// The parents of a commit, which has none if the clone is shallow
    /// there.
    async fn parents(&mut self, oid: &ObjectId, commit: Commit) -> io::Result<Vec<ObjectId>> {
        let is_cut = self.shallow().await?.contains(oid);
        Ok(if is_cut { Vec::new() } else { commit.parents })
    }

    async fn shallow(&mut self) -> io::Result<&HashSet<ObjectId>> {
        let commits = match self.shallow.take() {
            Some(commits) => commits,
            None => self.repo.shallow(self.algo()).await?,
        };
        Ok(self.shallow.insert(commits))
    }

    /// `get_oid_1`: the object of a name without a path. `None` if the name
    /// means nothing.
    async fn object(
        &mut self,
        name: &[u8],
        options: &ResolveOptions,
        expect: Option<Expect>,
    ) -> Result<Option<ObjectId>, NameError> {
        let Some((base, peels)) = split_peels(name) else {
            return Ok(None);
        };
        // The one next to the base comes last.
        let expect = peels.last().map_or(expect, Peel::expect);
        let mut found = self.ref_or_id(base, options, expect).await?;
        for peel in peels.iter().rev() {
            let Some(oid) = found else { break };
            found = self.apply(&oid, peel).await?;
        }
        Ok(found)
    }

    async fn ref_or_id(
        &mut self,
        name: &[u8],
        options: &ResolveOptions,
        expect: Option<Expect>,
    ) -> Result<Option<ObjectId>, NameError> {
        if let Some(oid) = self.basic(name, options).await? {
            return Ok(Some(oid));
        }
        // Git ignores a described name whose ID is ambiguous.
        if let Some(digits) = described_id(name) {
            return self.short_id(digits, Some(Expect::Commit)).await;
        }
        self.short_id(name, expect).await
    }

    async fn apply(
        &mut self,
        oid: &ObjectId,
        peel: &Peel<'_>,
    ) -> Result<Option<ObjectId>, NameError> {
        match *peel {
            Peel::Any => {
                let kind = self.repo.objects().object_type(oid).await?;
                Ok(kind.map(|_| *oid))
            }
            Peel::NotTag => self.peel(oid, None).await.map(Some),
            Peel::Type(kind) => self.peel(oid, Some(kind)).await.map(Some),
            Peel::Search(text) => {
                let start = self.peel(oid, Some(ObjectType::Commit)).await?;
                if text.is_empty() {
                    return Ok(Some(start));
                }
                self.search(text, vec![start]).await
            }
            Peel::Parent(n) => {
                let Some((oid, commit)) = self.commit(oid).await? else {
                    return Ok(None);
                };
                let Some(n) = n.checked_sub(1) else {
                    return Ok(Some(oid));
                };
                Ok(self.parents(&oid, commit).await?.get(n).copied())
            }
            Peel::Ancestor(n) => {
                let Some((mut oid, mut commit)) = self.commit(oid).await? else {
                    return Ok(None);
                };
                for left in (0..n).rev() {
                    let parents = self.parents(&oid, commit).await?;
                    let Some(&parent) = parents.first() else {
                        return Ok(None);
                    };
                    oid = parent;
                    if left == 0 {
                        break;
                    }
                    let next = read_commit(self.repo.objects(), &oid).await?;
                    let Some(next) = next else {
                        return Ok(None);
                    };
                    commit = next;
                }
                Ok(Some(oid))
            }
        }
    }

    /// `get_oid_basic`: a whole ID, a ref, or an entry of a reflog.
    async fn basic(
        &mut self,
        name: &[u8],
        options: &ResolveOptions,
    ) -> Result<Option<ObjectId>, NameError> {
        let warns = self.settings.warn_ambiguous_refs;
        if let Some(oid) = self.whole_id(name) {
            if warns && !self.dwim_ref(name).await?.is_empty() {
                let name = name.to_vec();
                self.warnings.push(NameWarning::AmbiguousRef { name });
            }
            return Ok(Some(oid));
        }
        let Some((name, position)) = split_reflog(name) else {
            return Ok(None);
        };
        if !name.is_empty() && has_empty_part(name) {
            return Ok(None);
        }
        let mut found = match position {
            None => {
                if let Some(whole) = self.interpret_whole(name).await? {
                    return Ok(Some(whole));
                }
                self.dwim_ref(name).await?
            }
            Some(_) if name.is_empty() => {
                // The reflog of the current branch, not that of `HEAD`.
                let mut found = self.dwim_ref(b"HEAD").await?;
                for head in &mut found {
                    head.name.clone_from(&head.target);
                }
                found
            }
            Some(_) => self.dwim_log(name).await?,
        };
        if found.is_empty() {
            return Ok(None);
        }
        if warns && (found.len() > 1 || self.is_short_id(name).await?) {
            let name = name.to_vec();
            self.warnings.push(NameWarning::AmbiguousRef { name });
        }
        let found = found.swap_remove(0);
        match position {
            Some(text) => self.in_reflog(name, &found, text, options).await,
            None => Ok(Some(found.oid)),
        }
    }

    /// The commit that `@{-N}` stands for if `HEAD` was detached then.
    async fn interpret_whole(&mut self, name: &[u8]) -> Result<Option<ObjectId>, NameError> {
        if !name.starts_with(b"@{-") {
            return Ok(None);
        }
        let branch = self.interpret_branch_name(name, BranchKinds::ALL).await?;
        let branch = branch.filter(|branch| branch.used == name.len());
        Ok(branch.and_then(|branch| self.whole_id(&branch.name)))
    }

    async fn read_log(&self, name: &[u8]) -> Result<Option<Vec<ReflogEntry>>, NameError> {
        Ok(self.repo.refs().read_reflog(name).await?)
    }

    /// The end of `get_oid_basic`, with `read_ref_at`: the value of a ref at
    /// an earlier time.
    async fn in_reflog(
        &mut self,
        name: &[u8],
        found: &RefMatch,
        text: &[u8],
        options: &ResolveOptions,
    ) -> Result<Option<ObjectId>, NameError> {
        let number = text.iter().try_fold(0_u64, |number, &byte| {
            let digit = byte.is_ascii_digit().then(|| u64::from(byte - b'0'))?;
            Some(number.saturating_mul(10).saturating_add(digit))
        });
        let (time, nth) = match number {
            Some(time) if time >= FIRST_TIME => (Some(time), 0),
            Some(nth) => (None, nth as usize),
            None => {
                let time = approxidate(text, options.now);
                if time.is_none() {
                    return Ok(None);
                }
                (time, 0)
            }
        };
        let log = self.read_log(&found.name).await?.unwrap_or_default();
        let newest_first = || log.iter().rev();
        let entry = match time {
            None => newest_first().nth(nth),
            Some(time) => newest_first().find(|entry| entry.time <= time),
        };
        let at = |entry: &ReflogEntry| (found.name.clone(), entry.time, entry.time_zone);
        if let Some(entry) = entry {
            let position = newest_first().position(|other| std::ptr::eq(other, entry));
            let after = position.and_then(|n| n.checked_sub(1));
            let after = after.and_then(|n| newest_first().nth(n));
            if let Some(after) = after.filter(|after| !after.old.is_null()) {
                if after.old != entry.new {
                    let (name, time, time_zone) = at(entry);
                    let warning = NameWarning::ReflogGap {
                        name,
                        time,
                        time_zone,
                    };
                    self.warnings.push(warning);
                }
                return Ok(Some(entry.new));
            }
            if time == Some(entry.time) {
                return Ok(Some(entry.new));
            }
            if entry.new != found.oid {
                let (name, time, time_zone) = at(entry);
                let warning = NameWarning::ReflogEnded {
                    name,
                    time,
                    time_zone,
                };
                self.warnings.push(warning);
            }
            return Ok(Some(found.oid));
        }
        if options.within_reflog {
            return Ok(None);
        }
        let shown = match found.name.strip_prefix(b"refs/heads/") {
            _ if !name.is_empty() => name,
            Some(branch) => branch,
            None => b"HEAD",
        };
        let too_short = || NameError::ReflogTooShort {
            name: shown.to_vec(),
            count: log.len(),
        };
        let Some(oldest) = log.first() else {
            // `@{0}` is the ref itself.
            let is_now = time.is_none() && nth == 0;
            return is_now.then_some(Some(found.oid)).ok_or_else(too_short);
        };
        if time.is_some() {
            self.warnings.push(NameWarning::ReflogTooShort {
                name: shown.to_vec(),
                time: oldest.time,
                time_zone: oldest.time_zone,
            });
            let created = oldest.old.is_null();
            return Ok(Some(if created { oldest.new } else { oldest.old }));
        }
        if nth == log.len() && !oldest.old.is_null() {
            return Ok(Some(oldest.old));
        }
        Err(too_short())
    }

    /// `:/text`: the newest commit in all of history whose message matches.
    async fn search_refs(&mut self, text: &[u8]) -> Result<Option<ObjectId>, NameError> {
        let refs = self.repo.refs();
        let mut names = vec![b"HEAD".to_vec()];
        let mut oids = Vec::new();
        for found in refs.list_refs(b"").await?.refs.into_iter().rev() {
            match found.value {
                RefValue::Id(oid) => oids.push(oid),
                RefValue::Symbolic(_) => names.push(found.name),
            }
        }
        for name in names {
            // Refs that are broken are left out.
            if let Ok(end) = resolve_ref(refs, &name).await {
                oids.splice(0..0, end.oid);
            }
        }
        let mut seen = HashSet::new();
        oids.retain(|oid| seen.insert(*oid));
        let mut starts = Vec::new();
        for oid in oids {
            if let Some((commit, _)) = self.commit(&oid).await? {
                starts.push(commit);
            }
        }
        self.search(text, starts).await
    }

    /// `get_oid_oneline`: the newest commit whose message matches.
    ///
    /// * `text`: a regular expression. `!-` before it finds a commit that
    ///   does not match, and `!!` stands for `!`.
    /// * `starts`: where to start.
    async fn search(
        &mut self,
        text: &[u8],
        starts: Vec<ObjectId>,
    ) -> Result<Option<ObjectId>, NameError> {
        let (text, negative) = match text {
            [b'!', b'-', text @ ..] => (text, true),
            [b'!', b'!', ..] => (&text[1..], false),
            // Reserved for later.
            [b'!', ..] => return Ok(None),
            text => (text, false),
        };
        // Without `REG_NEWLINE`, `.` matches line breaks, and `^` and `$`
        // only the ends of the message.
        let pattern = RegexBuilder::new(&String::from_utf8_lossy(text))
            .unicode(text.iter().any(|byte| !byte.is_ascii()))
            .dot_matches_new_line(true)
            .build();
        let pattern = pattern.map_err(|error| NameError::BadPattern {
            error: Box::new(error),
        })?;

        let mut seen = HashSet::new();
        let mut commits = Vec::new();
        let mut queue = BinaryHeap::new();
        let mut add = starts;
        loop {
            for oid in add {
                if !seen.insert(oid) {
                    continue;
                }
                if let Some(commit) = read_commit(self.repo.objects(), &oid).await? {
                    queue.push((commit.date(), Reverse(commits.len())));
                    commits.push(Some((oid, commit)));
                }
            }
            let Some((_, Reverse(newest))) = queue.pop() else {
                return Ok(None);
            };
            let Some((oid, commit)) = commits[newest].take() else {
                return Ok(None);
            };
            if pattern.is_match(&commit.message) != negative {
                return Ok(Some(oid));
            }
            add = self.parents(&oid, commit).await?;
        }
    }

    /// Whether an object is of the kind that is expected.
    async fn is_expected(&mut self, oid: &ObjectId, expect: Expect) -> Result<bool, NameError> {
        let mut oid = *oid;
        loop {
            let kind = self.repo.objects().object_type(&oid).await?;
            match (expect, kind) {
                (Expect::Committish | Expect::Treeish, Some(ObjectType::Tag)) => {
                    let Some(object) = self.tagged(&oid).await? else {
                        return Ok(false);
                    };
                    oid = object;
                }
                (Expect::Commit | Expect::Committish, kind) => {
                    return Ok(kind == Some(ObjectType::Commit));
                }
                (Expect::Tree, kind) => return Ok(kind == Some(ObjectType::Tree)),
                (Expect::Treeish, kind) => {
                    return Ok(matches!(kind, Some(ObjectType::Tree | ObjectType::Commit)));
                }
                (Expect::Blob, kind) => return Ok(kind == Some(ObjectType::Blob)),
            }
        }
    }

    /// The objects that a short ID can mean, and whether there is a choice
    /// to make. One that is the only candidate need not be as expected.
    async fn candidates(
        &mut self,
        digits: &[u8],
        expect: Option<Expect>,
    ) -> Result<Vec<ObjectId>, NameError> {
        let lengths = MIN_ABBREV..=self.algo().hexsz();
        let prefix = OidPrefix::parse(self.algo(), digits);
        let Some(prefix) = prefix.filter(|prefix| lengths.contains(&prefix.len())) else {
            return Ok(Vec::new());
        };
        let all = self.repo.objects().find_prefix(&prefix).await?;
        let Some(expect) = expect
            .or(self.settings.disambiguate)
            .filter(|_| all.len() > 1)
        else {
            return Ok(all);
        };
        let mut expected = Vec::new();
        for oid in &all {
            if self.is_expected(oid, expect).await? {
                expected.push(*oid);
            }
        }
        Ok(if expected.is_empty() { all } else { expected })
    }

    /// `get_short_oid`: the object whose ID starts with `digits`.
    async fn short_id(
        &mut self,
        digits: &[u8],
        expect: Option<Expect>,
    ) -> Result<Option<ObjectId>, NameError> {
        let oids = self.candidates(digits, expect).await?;
        if oids.len() < 2 {
            return Ok(oids.first().copied());
        }
        let mut candidates = Vec::new();
        for oid in oids {
            candidates.push(self.describe(oid).await?);
        }
        candidates.sort_by_key(|candidate| match candidate.kind {
            None => 0,
            Some(ObjectType::Tag) => 1,
            Some(ObjectType::Commit) => 2,
            Some(ObjectType::Tree) => 3,
            Some(ObjectType::Blob) => 4,
        });
        Err(NameError::Ambiguous {
            digits: digits.to_ascii_lowercase(),
            candidates,
        })
    }

    async fn is_short_id(&mut self, digits: &[u8]) -> Result<bool, NameError> {
        Ok(self.candidates(digits, None).await?.len() == 1)
    }

    /// `show_ambiguous_object`.
    async fn describe(&self, oid: ObjectId) -> Result<Candidate, NameError> {
        let short = self.abbreviate(&oid, None).await?;
        let objects = self.repo.objects();
        let kind = objects.object_type(&oid).await.unwrap_or(None);
        let date = |ident: &[u8], zone: Option<i32>| {
            date_of(ident)
                .map(|(time, own)| show_date(time, zone.unwrap_or(own), DateFormat::Short))
        };
        let line = |start: String, end: &[u8]| [start.as_bytes(), end].concat();
        let description = match kind {
            None => line(format!("{short} [bad object]"), b""),
            Some(kind @ (ObjectType::Tree | ObjectType::Blob)) => {
                line(format!("{short} {}", kind.name()), b"")
            }
            Some(ObjectType::Commit) => {
                let commit = read_commit(objects, &oid).await.unwrap_or(None);
                let (date, subject) = commit.map_or_else(Default::default, |commit| {
                    let date = date(&commit.author, None).unwrap_or_default();
                    (date, commit.subject())
                });
                line(format!("{short} commit {date} - "), &subject)
            }
            Some(ObjectType::Tag) => {
                let object = objects.read_object(&oid).await.unwrap_or(None);
                match object.and_then(|(_, data)| Tag::parse(self.algo(), &data)) {
                    Some(tag) => {
                        let date = date(&tag.tagger, Some(0));
                        let date = date.unwrap_or_else(|| show_date(0, 0, DateFormat::Short));
                        line(format!("{short} tag {date} - "), &tag.name)
                    }
                    None => line(format!("{short} [bad tag, could not parse it]"), b""),
                }
            }
        };
        Ok(Candidate {
            oid,
            kind,
            description,
        })
    }

    /// `repo_find_unique_abbrev`: the shortest start of an ID that no other
    /// object has.
    ///
    /// * `oid`: the ID. The object need not exist.
    /// * `min_len`: the fewest digits, or `None` for
    ///   [`NameSettings::abbrev`]. 0 gives all digits.
    pub async fn abbreviate(
        &self,
        oid: &ObjectId,
        min_len: Option<usize>,
    ) -> Result<String, NameError> {
        let hex = oid.to_string();
        let objects = self.repo.objects();
        let len = match min_len.or(self.settings.abbrev) {
            Some(len) => len,
            None => {
                // With 2^n objects, IDs start to collide at n/2 bits.
                let bits = objects.approximate_count().await?.checked_ilog2();
                let bits = bits.map_or(0, |bits| bits as usize + 1);
                bits.div_ceil(2).max(DEFAULT_ABBREV)
            }
        };
        if len == 0 || len >= hex.len() {
            return Ok(hex);
        }
        let others = objects.find_prefix(&OidPrefix::of(oid, len)).await?;
        let others = others.iter().filter(|other| *other != oid);
        let needed = others.map(|other| common_digits(oid, other) + 1).max();
        Ok(hex[..needed.unwrap_or(len).max(len)].to_owned())
    }
}

/// Take `~N`, `^N` and `^{…}` off the end of a name, the last one first.
/// `None` if a number is too large.
fn split_peels(name: &[u8]) -> Option<(&[u8], Vec<Peel<'_>>)> {
    let mut rest = name;
    let mut peels = Vec::new();
    loop {
        let digits = rest.iter().rev().take_while(|byte| byte.is_ascii_digit());
        let (start, digits) = rest.split_at(rest.len() - digits.count());
        if let [base @ .., mark @ (b'~' | b'^')] = start {
            let number = std::str::from_utf8(digits).ok()?;
            let number = match number {
                "" => 1,
                number => usize::try_from(number.parse::<i32>().ok()?).ok()?,
            };
            peels.push(match mark {
                b'~' => Peel::Ancestor(number),
                _ => Peel::Parent(number),
            });
            rest = base;
            continue;
        }
        let Some((base, peel)) = split_braces(rest) else {
            return Some((rest, peels));
        };
        peels.push(peel);
        rest = base;
    }
}

/// The start of `peel_onion`: `^{…}` at the end of a name.
fn split_braces(name: &[u8]) -> Option<(&[u8], Peel<'_>)> {
    let inner = name.strip_suffix(b"}")?;
    let start = inner.windows(2).rposition(|window| window == b"^{")?;
    let peel = match &inner[start + 2..] {
        b"" => Peel::NotTag,
        b"object" => Peel::Any,
        [b'/', text @ ..] => Peel::Search(text),
        kind => Peel::Type(ObjectType::from_name(kind)?),
    };
    Some((&name[..start], peel))
}

/// The name of a ref and what is in the braces, if the name ends in `@{…}`
/// and that is a place in a reflog. `None` if the name makes no sense.
fn split_reflog(name: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    let Some(inner) = name.strip_suffix(b"}") else {
        return Some((name, None));
    };
    let start = inner.windows(2).rposition(|window| window == b"@{");
    let Some(start) = start else {
        return Some((name, None));
    };
    let text = &inner[start + 2..];
    let is_branch =
        at_mark(&name[start..], &branch::UPSTREAM).or(at_mark(&name[start..], &branch::PUSH));
    if text.is_empty() || is_branch.is_some() {
        return Some((name, None));
    }
    if text.starts_with(b"-") {
        // `@{-1}` only makes sense at the start.
        return (start == 0).then_some((name, None));
    }
    // Git would read `HEAD@{1}^{nonsense}` as a date.
    (!text.contains(&b'}')).then_some((&name[..start], Some(text)))
}

/// `at_mark`: the length of the first of `marks` that `text` starts with,
/// whatever its case.
fn at_mark(text: &[u8], marks: &[&[u8]]) -> Option<usize> {
    let starts = |mark: &&&[u8]| {
        let start = text.get(..mark.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(mark))
    };
    marks.iter().find(starts).map(|mark| mark.len())
}

/// `ambiguous_path`: whether a part between slashes is empty, or only dots.
fn has_empty_part(name: &[u8]) -> bool {
    name.split(|&byte| byte == b'/')
        .any(|part| part.iter().all(|&byte| byte == b'.'))
}

/// `get_describe_name`: the digits in a name from `git describe`, such as
/// `v1.0-3-g1a2b3c4`.
fn described_id(name: &[u8]) -> Option<&[u8]> {
    let digits = name
        .iter()
        .rev()
        .take_while(|byte| byte.is_ascii_hexdigit());
    let (start, digits) = name.split_at(name.len() - digits.count());
    let start = start.strip_suffix(b"-g")?;
    let dash = start.iter().rposition(|&byte| byte == b'-')?;
    let (tag, count) = (&start[..dash], &start[dash + 1..]);
    let rules = NameRules {
        allow_one_level: true,
        ..NameRules::default()
    };
    let is_count = !count.is_empty() && count.iter().all(u8::is_ascii_hexdigit);
    (is_count && check_refname_format(tag, rules).is_some()).then_some(digits)
}

/// Where the path starts in `<rev>:<path>`. A `:` in braces does not count.
fn path_separator(name: &[u8]) -> Option<usize> {
    let mut depth = 0_usize;
    let mut last = 0;
    for (at, &byte) in name.iter().enumerate() {
        match byte {
            b'{' if matches!(last, b'@' | b'^') => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => return Some(at),
            _ => {}
        }
        last = byte;
    }
    None
}
