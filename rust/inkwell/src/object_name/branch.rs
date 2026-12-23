//! Short names of refs and branches: the parts of `refs.c`, `remote.c` and
//! `object-name.c` that expand and shorten them.

use super::{NameError, NameWarning, Names, at_mark};
use crate::hash::ObjectId;
use crate::odb::ObjectStore;
use crate::refs::{
    NameRules, RefError, RefStore, ResolvedRef, check_refname_format, check_store_name, resolve_ref,
};
use crate::tracking::PushDefault;

/// `ref_rev_parse_rules`: what to put before and after a short name.
const RULES: [(&str, &str); 6] = [
    ("", ""),
    ("refs/", ""),
    ("refs/tags/", ""),
    ("refs/heads/", ""),
    ("refs/remotes/", ""),
    ("refs/remotes/", "/HEAD"),
];

/// How often a name may expand to another one. Git has no limit, and a
/// reflog that names `@{-1}` crashes it.
const MAX_EXPANSIONS: usize = 10;

const BRANCHES: &[u8] = b"refs/heads/";

/// A ref that a short name can mean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefMatch {
    /// The full name.
    pub name: Vec<u8>,
    /// The ref that `name` leads to, if it is symbolic, else `name`.
    pub target: Vec<u8>,
    /// The value.
    pub oid: ObjectId,
}

/// `enum interpret_branch_kind`: what the text that is given to
/// [`Names::interpret_branch_name`] may stand for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BranchKinds {
    /// `INTERPRET_BRANCH_LOCAL`: local branches, such as `@{-1}`.
    pub local: bool,
    /// `INTERPRET_BRANCH_REMOTE`: remote-tracking branches, such as `@{u}`.
    pub remote: bool,
    /// `INTERPRET_BRANCH_HEAD`: `@` for `HEAD`.
    pub head: bool,
    /// Upstream branches elsewhere, such as in `refs/custom/`.
    pub other: bool,
}

impl BranchKinds {
    /// Everything.
    pub const ALL: Self = Self {
        local: true,
        remote: true,
        head: true,
        other: true,
    };
    /// Local branches only.
    pub const LOCAL: Self = Self {
        local: true,
        remote: false,
        head: false,
        other: false,
    };

    fn allow(self, name: &[u8]) -> bool {
        if name.starts_with(BRANCHES) {
            self.local
        } else if name.starts_with(b"refs/remotes/") {
            self.remote
        } else {
            self.other
        }
    }
}

/// The result of [`Names::interpret_branch_name`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpreted {
    /// What the start of the text stands for.
    pub name: Vec<u8>,
    /// The length of that start.
    pub used: usize,
}

/// One expansion of the start of a name.
struct Step {
    used: usize,
    name: Vec<u8>,
    /// Whether the result can be expanded again.
    again: bool,
}

#[derive(Clone, Copy)]
enum Mark {
    Upstream,
    Push,
}

#[maybe_async::maybe_async]
impl<O: ObjectStore, R: RefStore> Names<'_, O, R> {
    /// The ref with this full name, if it leads to an object.
    async fn lookup(&mut self, name: Vec<u8>) -> Result<Option<RefMatch>, NameError> {
        if check_store_name(&name).is_none() {
            return Ok(None);
        }
        let is_head = name == b"HEAD";
        match resolve_ref(self.repo.refs(), &name).await {
            Ok(ResolvedRef {
                name: target,
                oid: Some(oid),
            }) => return Ok(Some(RefMatch { name, target, oid })),
            Ok(end) if is_head || end.name == name => {}
            Err(RefError::TooDeep { .. }) if is_head => {}
            Ok(_) | Err(RefError::TooDeep { .. }) => {
                self.warnings.push(NameWarning::DanglingRef { name });
            }
            Err(RefError::Broken { .. } | RefError::InvalidName { .. }) => {
                if name.contains(&b'/') {
                    self.warnings.push(NameWarning::BrokenRef { name });
                }
            }
            Err(error) => return Err(error.into()),
        }
        Ok(None)
    }

    /// `refs_ref_exists`, without warnings.
    async fn ref_exists(&mut self, name: Vec<u8>) -> Result<bool, NameError> {
        let warnings = self.warnings.len();
        let found = self.lookup(name).await;
        self.warnings.truncate(warnings);
        Ok(found?.is_some())
    }

    /// `expand_ref`: the refs with this short name, without `@` and `@{…}`.
    async fn expand_ref(&mut self, name: &[u8]) -> Result<Vec<RefMatch>, NameError> {
        let mut found = Vec::new();
        for (before, after) in RULES {
            let full = [before.as_bytes(), name, after.as_bytes()].concat();
            found.extend(self.lookup(full).await?);
            if !found.is_empty() && !self.settings.warn_ambiguous_refs {
                break;
            }
        }
        Ok(found)
    }

    /// `substitute_branch_name`: what `name` stands for if all of it can be
    /// interpreted, else `name`.
    async fn substitute(&mut self, name: &[u8]) -> Result<Vec<u8>, NameError> {
        let interpreted = self.interpret_branch_name(name, BranchKinds::ALL).await?;
        Ok(match interpreted {
            Some(whole) if whole.used == name.len() => whole.name,
            _ => name.to_vec(),
        })
    }

    /// `repo_dwim_ref`: the refs that `name` can mean, the one that git
    /// uses first. Only that one is returned if
    /// [`NameSettings::warn_ambiguous_refs`](super::NameSettings::warn_ambiguous_refs)
    /// is off.
    ///
    /// * `name`: a short or full name, or one such as `@{u}`.
    pub async fn dwim_ref(&mut self, name: &[u8]) -> Result<Vec<RefMatch>, NameError> {
        let name = self.substitute(name).await?;
        self.expand_ref(&name).await
    }

    /// `repo_dwim_log`: like [`Self::dwim_ref`], for refs that have a
    /// reflog. If only the target of a symbolic ref has one, `name` is the
    /// target.
    ///
    /// * `name`: a short or full name, or one such as `@{u}`.
    pub async fn dwim_log(&mut self, name: &[u8]) -> Result<Vec<RefMatch>, NameError> {
        let name = self.substitute(name).await?;
        let warnings = self.warnings.len();
        let refs = self.expand_ref_all(&name).await;
        self.warnings.truncate(warnings);
        let mut found = Vec::new();
        for mut found_ref in refs? {
            if self.read_log(&found_ref.name).await?.is_none() {
                if self.read_log(&found_ref.target).await?.is_none() {
                    continue;
                }
                found_ref.name.clone_from(&found_ref.target);
            }
            found.push(found_ref);
            if !self.settings.warn_ambiguous_refs {
                break;
            }
        }
        Ok(found)
    }

    /// Like [`Self::expand_ref`], but always all refs.
    async fn expand_ref_all(&mut self, name: &[u8]) -> Result<Vec<RefMatch>, NameError> {
        let mut found = Vec::new();
        for (before, after) in RULES {
            let full = [before.as_bytes(), name, after.as_bytes()].concat();
            found.extend(self.lookup(full).await?);
        }
        Ok(found)
    }

    /// `refs_shorten_unambiguous_ref`: the shortest name that still means
    /// this ref.
    ///
    /// * `full_name`: the full name.
    /// * `strict`: no other ref may have the short name, even if git would
    ///   prefer this one.
    pub async fn shorten_ref(
        &mut self,
        full_name: &[u8],
        strict: bool,
    ) -> Result<Vec<u8>, NameError> {
        for (n, (before, after)) in RULES.iter().enumerate().skip(1).rev() {
            let short = full_name
                .strip_prefix(before.as_bytes())
                .and_then(|name| name.strip_suffix(after.as_bytes()));
            let Some(short) = short else {
                continue;
            };
            let mut is_taken = false;
            for (m, (before, after)) in RULES.iter().enumerate() {
                if m != n && (strict || m < n) && !is_taken {
                    let other = [before.as_bytes(), short, after.as_bytes()].concat();
                    is_taken = self.ref_exists(other).await?;
                }
            }
            if !is_taken {
                return Ok(short.to_vec());
            }
        }
        Ok(full_name.to_vec())
    }

    /// `repo_interpret_branch_name`: expand `@`, `@{-1}`, `main@{upstream}`
    /// and `main@{push}` at the start of a name. `None` if there is nothing
    /// to expand.
    ///
    /// * `name`: the name, which may go on after that.
    /// * `kinds`: what it may stand for.
    ///
    /// Fails with [`NameError::NoTracking`] if there is no such upstream
    /// branch. That is where git dies, unless `nonfatal_dangling_mark` is
    /// set.
    pub async fn interpret_branch_name(
        &mut self,
        name: &[u8],
        kinds: BranchKinds,
    ) -> Result<Option<Interpreted>, NameError> {
        let mut text = name.to_vec();
        let mut result: Option<Interpreted> = None;
        for _ in 0..MAX_EXPANSIONS {
            let Some(step) = self.interpret_once(&text, kinds).await? else {
                break;
            };
            // `used` counts in `text`, which starts with the last expansion.
            let used = match &result {
                None => Some(step.used),
                Some(last) => (step.used + last.used).checked_sub(last.name.len()),
            };
            let Some(used) = used.filter(|&used| used <= name.len()) else {
                break;
            };
            text = [&step.name, &name[used..]].concat();
            result = Some(Interpreted {
                name: step.name,
                used,
            });
            if !step.again {
                break;
            }
        }
        Ok(result)
    }

    async fn interpret_once(
        &mut self,
        name: &[u8],
        kinds: BranchKinds,
    ) -> Result<Option<Step>, NameError> {
        if kinds.local
            && let Some((nth, used)) = prior_checkout(name)
        {
            let branch = self.nth_prior_branch(nth).await?;
            return Ok(branch.map(|branch| Step {
                used,
                name: branch,
                again: used < name.len(),
            }));
        }
        if kinds.head && (name == b"@" || name.starts_with(b"@@{")) {
            return Ok(Some(Step {
                used: 1,
                name: b"HEAD".to_vec(),
                again: true,
            }));
        }
        let ends = (0..name.len()).filter(|&at| name[at] == b'@');
        for at in ends.take_while(|&at| !name[..at].contains(&b':')) {
            let (branch, rest) = name.split_at(at);
            let (mark, len) = if let Some(len) = at_mark(rest, &UPSTREAM) {
                (Mark::Upstream, len)
            } else if let Some(len) = at_mark(rest, &PUSH) {
                (Mark::Push, len)
            } else {
                continue;
            };
            let full = match mark {
                Mark::Upstream => self.upstream(branch).await?,
                Mark::Push => self.push_target(branch).await?,
            };
            if kinds.allow(&full) {
                return Ok(Some(Step {
                    used: at + len,
                    name: self.shorten_ref(&full, false).await?,
                    again: false,
                }));
            }
        }
        Ok(None)
    }

    /// `interpret_nth_prior_checkout`: the branch, or the commit, that was
    /// checked out before the last `nth` switches, from the reflog of
    /// `HEAD`.
    async fn nth_prior_branch(&mut self, nth: usize) -> Result<Option<Vec<u8>>, NameError> {
        let log = self.read_log(b"HEAD").await?.unwrap_or_default();
        let switches = log.iter().rev().filter_map(|entry| {
            let from = entry.message.strip_prefix(b"checkout: moving from ")?;
            let end = from.windows(4).position(|window| window == b" to ")?;
            Some(&from[..end])
        });
        Ok(switches.skip(nth - 1).map(<[u8]>::to_vec).next())
    }

    /// `repo_branch_get`: the short name of a branch.
    async fn branch(&mut self, name: &[u8]) -> Result<Vec<u8>, NameError> {
        if !name.is_empty() && name != b"HEAD" {
            return Ok(name.to_vec());
        }
        let head = resolve_ref(self.repo.refs(), b"HEAD").await?;
        let branch = head.name.strip_prefix(BRANCHES);
        branch
            .map(<[u8]>::to_vec)
            .ok_or_else(|| no_tracking("HEAD does not point to a branch".to_owned()))
    }

    /// `branch_get_upstream`: the full name of the ref that a branch is
    /// merged with, as it is stored here. It may not exist.
    ///
    /// * `branch`: the short name of the branch. Empty or `HEAD` is the
    ///   current one.
    ///
    /// Fails with [`NameError::NoTracking`] if there is none.
    pub async fn upstream(&mut self, branch: &[u8]) -> Result<Vec<u8>, NameError> {
        let branch = self.branch(branch).await?;
        let settings = self.settings;
        let shown = branch.escape_ascii();
        let Some((remote, merge)) = settings.tracking.merge(&branch) else {
            let exists = self.ref_exists([BRANCHES, &branch].concat()).await?;
            return Err(no_tracking(if exists {
                format!("no upstream configured for branch '{shown}'")
            } else {
                format!("no such branch: '{shown}'")
            }));
        };
        if let Some(name) = settings.tracking.tracking_ref(remote, merge) {
            return Ok(name);
        }
        if remote != b"." {
            let merge = merge.escape_ascii();
            return Err(no_tracking(format!(
                "upstream branch '{merge}' not stored as a remote-tracking branch"
            )));
        }
        let mut found = self.expand_ref(merge).await?;
        Ok(match found.len() {
            1 => found.swap_remove(0).target,
            _ => merge.to_vec(),
        })
    }

    /// `branch_get_push`: the full name of the ref that shows where
    /// `git push` last pushed a branch to. It may not exist.
    ///
    /// * `branch`: the short name of the branch. Empty or `HEAD` is the
    ///   current one.
    ///
    /// Fails with [`NameError::NoTracking`] if there is none.
    pub async fn push_target(&mut self, branch: &[u8]) -> Result<Vec<u8>, NameError> {
        let branch = self.branch(branch).await?;
        let tracking = &self.settings.tracking;
        let remote = tracking.push_remote(&branch);
        let full = [BRANCHES, &branch].concat();
        let remote_name = remote.name.escape_ascii();
        let pushed = |name: &[u8]| {
            tracking.pushed_ref(&remote, name).ok_or_else(|| {
                let name = name.escape_ascii();
                no_tracking(format!(
                    "push destination '{name}' on remote '{remote_name}' has no local tracking branch"
                ))
            })
        };
        if remote.has_push() {
            let destination = remote.push_destination(&full).ok_or_else(|| {
                let branch = branch.escape_ascii();
                no_tracking(format!(
                    "push refspecs for '{remote_name}' do not include '{branch}'"
                ))
            })?;
            return pushed(&destination);
        }
        if remote.mirror {
            return pushed(&full);
        }
        match tracking.push_default {
            PushDefault::Nothing => Err(no_tracking(
                "push has no destination (push.default is 'nothing')".to_owned(),
            )),
            PushDefault::SameName => pushed(&full),
            PushDefault::Upstream => self.upstream(&branch).await,
            PushDefault::Simple if remote.name != tracking.remote_name(&branch) => pushed(&full),
            PushDefault::Simple => {
                let upstream = self.upstream(&branch).await?;
                let same = pushed(&full)?;
                (same == upstream).then_some(same).ok_or_else(|| {
                    no_tracking("cannot resolve 'simple' push to a single destination".to_owned())
                })
            }
        }
    }

    /// `copy_branchname`: expand the start of a name, and keep the rest.
    ///
    /// * `name`: the name.
    /// * `kinds`: what it may stand for.
    pub async fn branch_name(
        &mut self,
        name: &[u8],
        kinds: BranchKinds,
    ) -> Result<Vec<u8>, NameError> {
        let start = self.interpret_branch_name(name, kinds).await?;
        Ok(start.map_or_else(
            || name.to_vec(),
            |start| [&start.name, &name[start.used..]].concat(),
        ))
    }

    /// `check_branch_ref`: the full name of a branch to create or use.
    ///
    /// * `name`: a short name, or one such as `@{-1}`.
    ///
    /// Fails with [`NameError::InvalidRefName`] if no branch may have the
    /// name.
    pub async fn branch_ref(&mut self, name: &[u8]) -> Result<Vec<u8>, NameError> {
        let short = self.branch_name(name, BranchKinds::LOCAL).await?;
        let full_name = [BRANCHES, &short].concat();
        let is_valid = !name.starts_with(b"-")
            && short != b"HEAD"
            && check_refname_format(&full_name, NameRules::default()).is_some();
        is_valid
            .then(|| full_name.clone())
            .ok_or(NameError::InvalidRefName { full_name })
    }
}

/// `check_tag_ref`: the full name of a tag to create or use.
///
/// * `name`: the short name.
///
/// Fails with [`NameError::InvalidRefName`] if no tag may have the name.
pub fn tag_ref(name: &[u8]) -> Result<Vec<u8>, NameError> {
    let full_name = [b"refs/tags/", name].concat();
    let is_valid = !name.starts_with(b"-")
        && name != b"HEAD"
        && check_refname_format(&full_name, NameRules::default()).is_some();
    is_valid
        .then(|| full_name.clone())
        .ok_or(NameError::InvalidRefName { full_name })
}

/// `upstream_mark`.
pub(super) const UPSTREAM: [&[u8]; 2] = [b"@{upstream}", b"@{u}"];
/// `push_mark`.
pub(super) const PUSH: [&[u8]; 2] = [b"@{push}", b"@{p}"];

/// The number in `@{-N}` at the start of `name`, and the length of it all.
fn prior_checkout(name: &[u8]) -> Option<(usize, usize)> {
    let rest = name.strip_prefix(b"@{-")?;
    let end = rest.iter().position(|&byte| byte == b'}')?;
    let number = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
    (number > 0).then_some((number, end + 4))
}

fn no_tracking(reason: String) -> NameError {
    NameError::NoTracking { reason }
}
