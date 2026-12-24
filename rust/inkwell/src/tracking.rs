//! Which remote-tracking branch belongs to a branch, from `remote.c` and
//! `refspec.c`.
//!
//! [`Tracking`] holds the configuration. The answers need the refs, too:
//! [`Names::upstream`](crate::object_name::Names::upstream) and
//! [`Names::push_target`](crate::object_name::Names::push_target) give them.

use std::collections::HashMap;

use crate::config::{ConfigEntry, ConfigError, split_key};
use crate::hash::HashAlgo;
use crate::odb::OidPrefix;
use crate::parse::maybe_bool;
use crate::refs::{NameRules, check_refname_format};

/// `enum push_default_type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PushDefault {
    Nothing,
    /// `matching` and `current`, which push a branch to the same name.
    SameName,
    #[default]
    Simple,
    Upstream,
}

/// `struct remote_state`: the settings of branches and remotes.
#[derive(Clone, Debug, Default)]
pub struct Tracking {
    branches: HashMap<Vec<u8>, Branch>,
    remotes: Vec<Remote>,
    /// `remote.pushDefault`.
    push_remote: Option<Vec<u8>>,
    pub(crate) push_default: PushDefault,
    /// `url.<base>.insteadOf`: the base and what it replaces.
    rewrites: Vec<(Vec<u8>, Vec<u8>)>,
    /// `url.<base>.pushInsteadOf`.
    push_rewrites: Vec<(Vec<u8>, Vec<u8>)>,
}

/// `struct branch`.
#[derive(Clone, Debug, Default)]
struct Branch {
    remote: Option<Vec<u8>>,
    push_remote: Option<Vec<u8>>,
    /// Git uses only the first `merge` here.
    merge: Option<Vec<u8>>,
}

/// `struct remote`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Remote {
    pub name: Vec<u8>,
    fetch: Vec<Refspec>,
    push: Vec<Refspec>,
    pub mirror: bool,
    urls: Vec<Vec<u8>>,
    push_urls: Vec<Vec<u8>>,
}

/// `struct refspec_item`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Refspec {
    src: Vec<u8>,
    dst: Option<Vec<u8>>,
    negative: bool,
    pattern: bool,
    /// The push refspec `:`.
    matching: bool,
}

impl Tracking {
    /// `read_config`: take the settings that matter from a configuration.
    /// Files in `.git/remotes` and `.git/branches` are not read.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `entries`: all settings, in the order git reads them. Others are
    ///   ignored.
    pub fn from_config(algo: HashAlgo, entries: &[ConfigEntry]) -> Result<Self, ConfigError> {
        let mut tracking = Self::default();
        for (key, value) in entries {
            let bad = |reason| ConfigError {
                key: key.clone(),
                reason,
            };
            tracking.set(algo, key, value.as_deref()).map_err(bad)?;
        }
        tracking.rewrite_urls();
        Ok(tracking)
    }

    /// `handle_config` and `git_default_push_config`.
    fn set(
        &mut self,
        algo: HashAlgo,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), &'static str> {
        let Some((section, subsection, name)) = split_key(key) else {
            return Ok(());
        };
        let text = || value.map(<[u8]>::to_vec).ok_or("the value is missing");
        match (section.as_slice(), subsection, name.as_slice()) {
            (b"push", None, b"default") => {
                self.push_default = match text()?.as_slice() {
                    b"nothing" => PushDefault::Nothing,
                    b"matching" | b"current" => PushDefault::SameName,
                    b"simple" => PushDefault::Simple,
                    b"upstream" | b"tracking" => PushDefault::Upstream,
                    _ => return Err("must be nothing, matching, simple, upstream or current"),
                };
            }
            (b"remote", None, b"pushdefault") => self.push_remote = Some(text()?),
            (b"branch", Some(b""), _) => return Err("the branch has no name"),
            (b"branch", Some(branch), _) => {
                let branch = self.branches.entry(branch.to_vec()).or_default();
                match name.as_slice() {
                    b"remote" => branch.remote = Some(text()?),
                    b"pushremote" => branch.push_remote = Some(text()?),
                    b"merge" => {
                        let merge = text()?;
                        branch.merge.get_or_insert(merge);
                    }
                    _ => {}
                }
            }
            (b"url", Some(base), b"insteadof") => self.rewrites.push((base.to_vec(), text()?)),
            (b"url", Some(base), b"pushinsteadof") => {
                self.push_rewrites.push((base.to_vec(), text()?));
            }
            (b"remote", Some(remote), _) if !remote.starts_with(b"/") => {
                let remote = self.remote_mut(remote);
                let spec = |fetch| {
                    let spec = Refspec::parse(algo, &text()?, fetch);
                    spec.ok_or("the refspec is not valid")
                };
                match name.as_slice() {
                    b"fetch" => remote.fetch.push(spec(true)?),
                    b"push" => remote.push.push(spec(false)?),
                    b"mirror" => remote.mirror = maybe_bool(value).ok_or("must be a boolean")?,
                    b"url" => add_url(&mut remote.urls, text()?),
                    b"pushurl" => add_url(&mut remote.push_urls, text()?),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// `make_remote`.
    fn remote_mut(&mut self, name: &[u8]) -> &mut Remote {
        let known = self.remotes.iter().position(|remote| remote.name == name);
        let index = known.unwrap_or_else(|| {
            self.remotes.push(Remote {
                name: name.to_vec(),
                ..Remote::default()
            });
            self.remotes.len() - 1
        });
        &mut self.remotes[index]
    }

    /// `alias_all_urls`.
    fn rewrite_urls(&mut self) {
        for remote in &mut self.remotes {
            for url in &mut remote.push_urls {
                *url = rewrite(url, &self.rewrites).unwrap_or_else(|| url.clone());
            }
            if remote.push_urls.is_empty() {
                let aliases = remote.urls.iter();
                let aliases = aliases.filter_map(|url| rewrite(url, &self.push_rewrites));
                remote.push_urls = aliases.collect();
            }
            for url in &mut remote.urls {
                *url = rewrite(url, &self.rewrites).unwrap_or_else(|| url.clone());
            }
        }
    }

    /// `remotes_remote_for_branch`: the name of the remote to fetch from.
    pub(crate) fn remote_name(&self, branch: &[u8]) -> &[u8] {
        let configured = self.branches.get(branch).and_then(|b| b.remote.as_deref());
        configured.unwrap_or(match self.remotes.as_slice() {
            [only] => &only.name,
            _ => b"origin",
        })
    }

    /// `remotes_pushremote_for_branch`: the remote to push to.
    pub(crate) fn push_remote(&self, branch: &[u8]) -> Remote {
        let configured = self.branches.get(branch);
        let configured = configured.and_then(|b| b.push_remote.as_deref());
        let name = configured
            .or(self.push_remote.as_deref())
            .unwrap_or_else(|| self.remote_name(branch));
        self.remote(name)
    }

    /// `remotes_remote_get`: the settings of a remote. A name without
    /// settings is a URL.
    fn remote(&self, name: &[u8]) -> Remote {
        let known = self.remotes.iter().find(|remote| remote.name == name);
        known.cloned().unwrap_or_else(|| Remote {
            name: name.to_vec(),
            urls: vec![rewrite(name, &self.rewrites).unwrap_or_else(|| name.to_vec())],
            push_urls: rewrite(name, &self.push_rewrites).into_iter().collect(),
            ..Remote::default()
        })
    }

    /// The remote and the first `merge` of a branch that has both.
    pub(crate) fn merge(&self, branch: &[u8]) -> Option<(&[u8], &[u8])> {
        let branch = self.branches.get(branch)?;
        Some((branch.remote.as_deref()?, branch.merge.as_deref()?))
    }

    /// `remote_find_tracking`: where a ref of a remote is stored.
    pub(crate) fn tracking_ref(&self, remote: &[u8], name: &[u8]) -> Option<Vec<u8>> {
        apply(&self.remote(remote).fetch, name)
    }

    /// `find_tracked_branch`: the remotes that store something in a ref, and the
    /// full name that it has there.
    pub(crate) fn sources_of(&self, name: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let sources = self.remotes.iter().filter_map(|remote| {
            let specs = remote.fetch.iter().filter(|spec| !spec.negative);
            let mut sources = specs.filter_map(|spec| {
                let dst = spec.dst.as_deref()?;
                let source = match spec.pattern {
                    true => expand(dst, name, &spec.src)?,
                    false => (dst == name).then(|| spec.src.clone())?,
                };
                (!is_excluded(&remote.fetch, &source)).then_some(source)
            });
            Some((remote.name.clone(), sources.next()?))
        });
        sources.collect()
    }

    /// `check_tracking_name`: where each remote's ref would be stored here, with
    /// the names of the remotes.
    ///
    /// * `name`: the full name of the ref at the remotes.
    pub fn stored_refs(&self, name: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let stored = self.remotes.iter().filter_map(|remote| {
            let stored = apply(&remote.fetch, name)?;
            Some((remote.name.clone(), stored))
        });
        stored.collect()
    }

    /// `validate_remote_tracking_branch`: whether a remote stores something in a
    /// ref.
    ///
    /// * `name`: the full name of the ref.
    pub fn is_tracking_ref(&self, name: &[u8]) -> bool {
        !self.sources_of(name).is_empty()
    }

    /// `tracking_for_push_dest`: where a ref is stored after a push. For a
    /// URL, that is the only remote with the same URL.
    pub(crate) fn pushed_ref(&self, remote: &Remote, name: &[u8]) -> Option<Vec<u8>> {
        let is_known = self.remotes.iter().any(|known| known.name == remote.name);
        let mut same_url = self
            .remotes
            .iter()
            .filter(|known| matches!(remote.push_urls(), [url] if known.push_urls().contains(url)));
        let remote = match (is_known, same_url.next(), same_url.next()) {
            (false, Some(only), None) => only,
            _ => remote,
        };
        apply(&remote.fetch, name)
    }
}

impl Remote {
    /// Whether there are refspecs for pushing.
    pub fn has_push(&self) -> bool {
        !self.push.is_empty()
    }

    /// The name that the push refspecs give a ref at the remote.
    pub fn push_destination(&self, name: &[u8]) -> Option<Vec<u8>> {
        apply(&self.push, name)
    }

    /// `push_url_of_remote`.
    fn push_urls(&self) -> &[Vec<u8>] {
        match self.push_urls.as_slice() {
            [] => &self.urls,
            urls => urls,
        }
    }
}

impl Refspec {
    /// `parse_refspec`. `None` if it is not valid.
    ///
    /// * `algo`: the repository's hash algorithm.
    /// * `text`: the refspec.
    /// * `fetch`: whether it is for fetching, not for pushing.
    fn parse(algo: HashAlgo, text: &[u8], fetch: bool) -> Option<Self> {
        let negative = text.starts_with(b"^");
        let force = text.starts_with(b"+");
        let text = &text[usize::from(negative || force)..];
        let mut spec = Self {
            src: Vec::new(),
            dst: None,
            negative,
            pattern: false,
            matching: false,
        };
        if !negative && !fetch && text == b":" {
            spec.matching = true;
            return Some(spec);
        }
        let colon = text.iter().rposition(|&byte| byte == b':');
        let (src, dst) = match colon {
            Some(_) if negative => return None,
            Some(at) => (&text[..at], Some(&text[at + 1..])),
            None => (text, None),
        };
        let has_star = |name: &[u8]| name.contains(&b'*');
        spec.pattern = has_star(src);
        match dst {
            Some(dst) if has_star(dst) != spec.pattern => return None,
            None if spec.pattern && !negative && fetch => return None,
            _ => {}
        }
        let is_name = |name: &[u8]| {
            let rules = NameRules {
                allow_one_level: true,
                refspec_pattern: spec.pattern,
            };
            check_refname_format(name, rules).is_some()
        };
        spec.src = if src == b"@" { b"HEAD" } else { src }.to_vec();
        spec.dst = dst.map(<[u8]>::to_vec);
        let src = spec.src.as_slice();
        let is_id = src.len() == algo.hexsz() && OidPrefix::parse(algo, src).is_some();
        let is_valid = if negative {
            !is_id && is_name(src)
        } else if fetch {
            (src.is_empty() || is_id || is_name(src))
                && dst.is_none_or(|dst| dst.is_empty() || is_name(dst))
        } else {
            let needs_name = !src.is_empty() && spec.pattern || dst.is_none();
            (!needs_name || is_name(src)) && dst.is_none_or(is_name)
        };
        is_valid.then_some(spec)
    }

    /// `refspec_match`.
    fn matches(&self, name: &[u8]) -> bool {
        if self.pattern {
            expand(&self.src, name, b"*").is_some()
        } else {
            self.src == name
        }
    }
}

/// `match_refname_with_pattern`: if `name` matches `pattern`, put what the
/// `*` stands for into `replacement`.
fn expand(pattern: &[u8], name: &[u8], replacement: &[u8]) -> Option<Vec<u8>> {
    let split = |text: &'_ [u8]| {
        let star = text.iter().position(|&byte| byte == b'*')?;
        Some((text[..star].to_vec(), text[star + 1..].to_vec()))
    };
    let (start, end) = split(pattern)?;
    let middle = name.strip_prefix(start.as_slice())?;
    let middle = middle.strip_suffix(end.as_slice())?;
    let (start, end) = split(replacement)?;
    Some([start.as_slice(), middle, &end].concat())
}

/// `apply_refspecs`: the destination of `name`.
fn apply(specs: &[Refspec], name: &[u8]) -> Option<Vec<u8>> {
    if is_excluded(specs, name) {
        return None;
    }
    specs.iter().filter(|spec| !spec.negative).find_map(|spec| {
        let dst = spec.dst.as_deref()?;
        if spec.pattern {
            expand(&spec.src, name, dst)
        } else {
            (spec.src == name).then(|| dst.to_vec())
        }
    })
}

/// `refspec_find_negative_match`. As in git, patterns are compared with the
/// destination here, although `name` is a source.
fn is_excluded(specs: &[Refspec], name: &[u8]) -> bool {
    let negative = || specs.iter().filter(|spec| spec.negative);
    let positive = specs.iter().filter(|spec| !spec.negative);
    let mut sources = positive.filter_map(|spec| {
        if spec.pattern {
            expand(spec.dst.as_deref().unwrap_or(&spec.src), name, &spec.src)
        } else {
            (spec.matching || spec.src == name).then(|| name.to_vec())
        }
    });
    sources.any(|source| negative().any(|spec| spec.matches(&source)))
}

/// `add_url`: an empty URL removes those before it.
fn add_url(urls: &mut Vec<Vec<u8>>, url: Vec<u8>) {
    if url.is_empty() {
        urls.clear();
    } else {
        urls.push(url);
    }
}

/// `alias_url`: replace the longest start of `url` that has a rule.
fn rewrite(url: &[u8], rules: &[(Vec<u8>, Vec<u8>)]) -> Option<Vec<u8>> {
    let matching = rules.iter().filter(|(_, start)| url.starts_with(start));
    // The first one if several are equally long.
    let (base, start) = matching.rev().max_by_key(|(_, start)| start.len())?;
    Some([base.as_slice(), &url[start.len()..]].concat())
}

#[cfg(test)]
mod tests {
    use super::{ConfigEntry, Refspec, Tracking, apply};
    use crate::hash::HashAlgo;

    fn specs(fetch: bool, texts: &[&str]) -> Option<Vec<Refspec>> {
        let parse = |text: &&str| Refspec::parse(HashAlgo::Sha1, text.as_bytes(), fetch);
        texts.iter().map(parse).collect()
    }

    #[test]
    fn refspecs_are_checked() {
        // From `t/t5511-refspec.sh`.
        for (fetch, text, valid) in [
            (false, "", false),
            (false, ":", true),
            (false, "::", false),
            (false, "+:", true),
            (true, "", true),
            (true, ":", true),
            (true, "::", false),
            (false, "refs/heads/*:refs/remotes/frotz/*", true),
            (false, "refs/heads/*:refs/remotes/frotz", false),
            (false, "refs/heads:refs/remotes/frotz/*", false),
            (true, "refs/heads/*", false),
            (false, "refs/heads/*", true),
            (false, "HEAD~4:refs/remotes/frotz/new", true),
            (true, "HEAD~4:refs/remotes/frotz/new", false),
            (false, "HEAD~4", false),
            (false, "refs/heads/ nitfol", false),
            (false, "HEAD:", false),
            (true, "HEAD:", true),
            (true, "^refs/heads/x", true),
            (true, "^refs/heads/x:y", false),
            (true, "^", false),
        ] {
            let parsed = Refspec::parse(HashAlgo::Sha1, text.as_bytes(), fetch);
            assert_eq!(parsed.is_some(), valid, "{fetch} {text:?}");
        }
    }

    #[test]
    fn names_are_mapped() {
        let specs = specs(true, &["+refs/heads/a*z:refs/x/*", "refs/heads/b:refs/y"]).unwrap();
        let map = |name: &str| apply(&specs, name.as_bytes());
        assert_eq!(map("refs/heads/amz"), Some(b"refs/x/m".to_vec()));
        assert_eq!(map("refs/heads/az"), Some(b"refs/x/".to_vec()));
        assert_eq!(map("refs/heads/b"), Some(b"refs/y".to_vec()));
        assert_eq!(map("refs/heads/a"), None);
    }

    #[test]
    fn a_url_uses_the_remote_with_the_same_url() {
        let entries = [
            ("remote.one.url", "short:x"),
            ("remote.one.fetch", "refs/heads/*:refs/remotes/one/*"),
            ("remote.two.url", "https://example.com/y"),
            ("url.https://example.com/.insteadof", "short:"),
            ("remote.pushdefault", "https://example.com/x"),
        ];
        let entry =
            |(key, value): (&str, &str)| -> ConfigEntry { (key.into(), Some(value.into())) };
        let entries = entries.map(entry);
        let tracking = Tracking::from_config(HashAlgo::Sha1, &entries).unwrap();
        let remote = tracking.push_remote(b"main");
        let pushed = tracking.pushed_ref(&remote, b"refs/heads/main");
        assert_eq!(pushed, Some(b"refs/remotes/one/main".to_vec()));
        let bad = [entry(("push.default", "x"))];
        assert!(Tracking::from_config(HashAlgo::Sha1, &bad).is_err());
    }
}
