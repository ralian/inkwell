//! `ink switch`, from `builtin/checkout.c`.

use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write, stdout};
use std::process::ExitCode;
use std::sync::Arc;

use inkwell::branch::{
    AutoTrack, Operation, Upstream, UpstreamError, is_bisecting, remove_branch_state,
    worktree_using,
};
use inkwell::cache_tree::{WriteTreeMode, WriteTreeOptions};
use inkwell::checkout::{
    CheckoutError, LocalChanges, Obstacle, ProblemKind, Rejected, TreeSwitch, local_changes,
};
use inkwell::commit_reach::read_commit;
use inkwell::config::Config;
use inkwell::date::current_time;
use inkwell::dir::Excludes;
use inkwell::hash::ObjectId;
use inkwell::hook::{HookInput, Hooks};
use inkwell::ident::{Ident, IdentEnv, Role};
use inkwell::lockfile::{LockOptions, LockRepository, hold_locked_index};
use inkwell::object_name::{BranchKinds, NameError, NameSettings, Names, ResolveOptions};
use inkwell::odb::{FileStore, ObjectType};
use inkwell::read_cache::{IndexState, ReadOptions, RefreshOptions, WriteOptions};
use inkwell::refs::{
    Change, Expected, FileRefStore, RefLog, RefStore, RefUpdate, RefValue, resolve_ref,
};
use inkwell::repository::Repository;
use inkwell::setup::Discovered;

use crate::color::report;
use crate::common::{
    discover, index_changed, open_hooks, refuse_sparse_checkout, run_hooks, tree_of,
};
use crate::{Abort, Outcome, prompt};

const BRANCHES: &[u8] = b"refs/heads/";
/// The events that switching has.
const EVENTS: [&str; 3] = [
    "post-index-change",
    "reference-transaction",
    "post-checkout",
];
/// How many of the commits that are left behind are shown.
const SHOWN_COMMITS: usize = 4;

type Fallible<T> = Result<T, Box<dyn Error>>;

/// Change to another branch.
///
/// Local changes stay. If one of them is in a file that has to change, nothing
/// happens.
#[derive(clap::Args)]
pub struct Args {
    /// The branch to change to, `-` for the one before, or where a new branch
    /// starts
    #[arg(value_name = "BRANCH")]
    branch: Option<OsString>,
    /// Choose the branch from a list. This is the default in a terminal, if
    /// nothing says what to change to
    #[arg(
        short,
        long,
        conflicts_with_all = ["branch", "create", "force_create", "orphan", "track"]
    )]
    interactive: bool,
    /// Make a new branch and change to it
    #[arg(short, long, value_name = "NEW-BRANCH")]
    create: Option<OsString>,
    /// The same, but if the branch exists, it starts anew
    #[arg(short = 'C', long, value_name = "NEW-BRANCH")]
    force_create: Option<OsString>,
    /// Make a new branch without any commits, and remove all tracked files
    #[arg(long, value_name = "NEW-BRANCH")]
    orphan: Option<OsString>,
    /// Change to a commit, without being on a branch
    #[arg(short, long)]
    detach: bool,
    /// Throw away local changes, also what is in place of a tracked file. If
    /// other untracked files are in the way, nothing happens
    #[arg(long)]
    discard_changes: bool,
    /// Throw away local changes, and untracked files that are in the way
    #[arg(short, long)]
    force: bool,
    /// If there is no such branch, make it from the one of a remote with the
    /// same name. This is the default
    #[arg(long, overrides_with = "no_guess")]
    guess: bool,
    /// Do not look for branches of remotes
    #[arg(long, overrides_with = "guess")]
    no_guess: bool,
    /// Make the branch that the new one starts at its upstream
    #[arg(short, long, overrides_with = "no_track")]
    track: bool,
    /// Do not give the new branch an upstream
    #[arg(long, overrides_with = "track")]
    no_track: bool,
    /// Also change to a branch that another work tree uses
    #[arg(long)]
    ignore_other_worktrees: bool,
    /// Print only errors
    #[arg(short, long)]
    quiet: bool,
    /// Go without hooks. Git has no such option
    #[arg(long)]
    no_hooks: bool,
}

/// What `HEAD` was.
struct Old {
    /// The full name of the branch, or `None` if `HEAD` was detached.
    branch: Option<Vec<u8>>,
    commit: Option<ObjectId>,
}

/// `struct branch_info`: what to change to.
struct Target {
    /// What the user wrote, or the short name of the branch.
    name: Vec<u8>,
    /// The full name of the ref, for filters.
    ref_name: Option<Vec<u8>>,
    /// The full name of the branch, if it is one.
    branch: Option<Vec<u8>>,
    commit: ObjectId,
}

/// A branch to be made.
struct NewBranch {
    name: Vec<u8>,
    /// Whether it exists.
    exists: bool,
    /// Whether it gets no commit.
    orphan: bool,
}

/// What the parts of the command need.
struct Switch<'a> {
    args: &'a Args,
    found: &'a Discovered,
    repo: &'a Repository,
    settings: &'a NameSettings,
    hooks: Option<Arc<Hooks>>,
    committer: Vec<u8>,
}

/// Change to a branch.
pub fn run(args: &Args) -> Outcome {
    let (env, found) = discover()?;
    let mut repo = found.open()?;
    refuse_sparse_checkout(&found)?;
    let hooks = (!args.no_hooks).then(|| open_hooks(&found, &env, &EVENTS));
    let hooks = hooks.transpose()?.map(Arc::new);
    if let Some(hooks) = &hooks {
        repo = repo.with_hooks(Arc::clone(hooks));
    }
    let ident_env = IdentEnv::from_vars(|name| std::env::var_os(name));
    let committer = Ident::new(Role::Committer, &found.config, &ident_env, current_time())?;
    let settings = NameSettings::from_config(repo.hash_algo(), found.config.entries())?;
    let switch = Switch {
        args,
        found: &found,
        repo: &repo,
        settings: &settings,
        hooks,
        committer: committer.line(),
    };
    let excludes = Excludes::from_config(&found.config, &env.config)?;
    let mut names = Names::new(&repo, &settings);
    let outcome = switch.run(&mut names, &excludes);
    warn(&mut names);
    outcome
}

/// Print the warnings about names that were found since the last time.
fn warn(names: &mut RepoNames) {
    let warnings = names.warnings.drain(..);
    let mut warnings: Vec<_> = warnings.map(|warning| warning.to_string()).collect();
    warnings.dedup();
    for warning in warnings {
        report!("warning: {warning}");
    }
}

type RepoNames<'a> = Names<'a, FileStore, FileRefStore>;

impl Switch<'_> {
    fn config(&self) -> &Config {
        &self.found.config
    }

    /// `checkout_main` and `checkout_branch`
    fn run(&self, names: &mut RepoNames, excludes: &Excludes) -> Outcome {
        let args = self.args;
        let new_names = [&args.create, &args.force_create, &args.orphan];
        if new_names.iter().filter(|name| name.is_some()).count() > 1 {
            return Err("options '-c', '-C', and '--orphan' cannot be used together".into());
        }
        let mut new_name = new_names.into_iter().flatten().next().map(bytes);
        if args.track && new_name.is_none() {
            new_name = Some(self.name_of_tracked()?);
        }

        let mut start = args.branch.as_ref().map(bytes);
        if start.as_deref() == Some(b"-") {
            start = Some(b"@{-1}".to_vec());
        }
        // Scripts get the same error as from git.
        let names_nothing = start.is_none() && new_name.is_none() && !args.detach;
        if args.interactive || names_nothing && prompt::has_terminal() {
            start = self.pick_branch()?;
            if start.is_none() {
                eprintln!("There is no other branch.");
                return Ok(ExitCode::SUCCESS);
            }
        }
        let mut target = None;
        if let Some(start) = start {
            target = match self.find_target(names, &start)? {
                Some(target) => Some(target),
                None => {
                    let guessed = self.guess(names, &start, new_name.is_none())?;
                    let invalid = || format!("invalid reference: {}", text(&start));
                    let guessed = guessed.ok_or_else(invalid)?;
                    new_name = Some(start);
                    self.find_target(names, &guessed)?
                }
            };
        }

        warn(names);

        let new = new_name.map(|name| self.check_new_branch(names, name));
        let new = new.transpose()?;
        self.check_options(new.as_ref(), target.as_ref())?;
        if let (Some(target), None, false) = (&target, &new, args.detach)
            && target.branch.is_none()
        {
            return Err(self.expected_branch(names, target)?);
        }
        self.check_operations()?;
        let used = match (&new, &target) {
            (Some(new), _) if args.force_create.is_some() => Some(full_name(&new.name)),
            (None, Some(target)) if !args.detach => target.branch.clone(),
            _ => None,
        };
        let old = self.read_head()?;
        if let Some(branch) = used {
            self.check_other_worktrees(&old, &branch)?;
        }

        if let (None, Some(new), Some(_), None) = (&target, &new, &old.branch, old.commit) {
            // `switch_unborn_to_new_branch`
            self.set_head(&new.name, b"checkout -b".to_vec())?;
            self.tell(&format!("Switched to a new branch '{}'", text(&new.name)));
            return Ok(ExitCode::SUCCESS);
        }
        self.switch(names, excludes, &old, target, new)
    }

    /// Let the user choose a branch. `None` if there is only the current one.
    fn pick_branch(&self) -> Fallible<Option<Vec<u8>>> {
        prompt::check_terminal()?;
        let current = self.read_head()?.branch;
        let refs = self.repo.list_refs(BRANCHES)?.refs.into_iter();
        let others = refs.filter(|found| Some(&found.name) != current.as_ref());
        let names = others.map(|found| found.name[BRANCHES.len()..].to_vec());
        let options: Vec<_> = names.map(|name| (text(&name), name)).collect();
        if options.is_empty() {
            return Ok(None);
        }
        prompt::pick_one("Switch to a branch", options).map(Some)
    }

    /// `--track` without a name: `origin/topic` makes `topic`.
    fn name_of_tracked(&self) -> Fallible<Vec<u8>> {
        let start = self.args.branch.as_ref().map(bytes);
        let start = start.filter(|start| start != b"--");
        let start = start.ok_or("--track needs a branch name")?;
        let short = start.strip_prefix(b"refs/").unwrap_or(&start);
        let short = short.strip_prefix(b"remotes/").unwrap_or(short);
        let slash = short.iter().position(|&byte| byte == b'/');
        let name = slash.map(|at| &short[at + 1..]);
        let name = name.filter(|name| !name.is_empty());
        Ok(name.ok_or("missing branch name; try -c")?.to_vec())
    }

    /// `parse_branchname_arg` and `setup_new_branch_info_and_source_tree`.
    /// `None` if the name means nothing.
    fn find_target(&self, names: &mut RepoNames, name: &[u8]) -> Fallible<Option<Target>> {
        let options = ResolveOptions {
            prefix: self.found.prefix.clone(),
            ..ResolveOptions::default()
        };
        let mut oid = match names.resolve_merge_base(name, &options) {
            Ok(oid) => oid,
            Err(error @ NameError::Io(_)) => return Err(error.into()),
            Err(_) => return Ok(None),
        };
        let ref_name = names.dwim_ref(name)?.into_iter().next();
        let short = names.branch_name(name, BranchKinds::LOCAL)?;
        let branch = full_name(&short);
        // The branch counts, even if a tag has the same name. A name that is not
        // allowed is no branch.
        let is_branch = match resolve_ref(self.repo.refs(), &branch) {
            Ok(end) => end.oid.inspect(|&found| oid = found).is_some(),
            Err(_) => false,
        };
        let commit = names.peel(&oid, Some(ObjectType::Commit));
        let shown = text(&short);
        let commit =
            commit.map_err(|_| format!("Cannot switch branch to a non-commit '{shown}'"))?;
        Ok(Some(Target {
            name: short,
            ref_name: ref_name.map(|found| found.target),
            branch: is_branch.then_some(branch),
            commit,
        }))
    }

    /// `unique_tracking_name`: the ref of a remote's branch with this name, if
    /// one is wanted and there is only one.
    ///
    /// * `may_create`: whether no other name was given for a new branch.
    fn guess(
        &self,
        names: &mut RepoNames,
        name: &[u8],
        may_create: bool,
    ) -> Fallible<Option<Vec<u8>>> {
        let args = self.args;
        let config = self.config();
        let is_wanted =
            args.guess || !args.no_guess && config.bool("checkout.guess")? != Some(false);
        if !is_wanted || !may_create || args.track || args.no_track {
            return Ok(None);
        }
        let mut found = self.settings.tracking.stored_refs(&full_name(name));
        found.retain(|(_, stored)| {
            let end = resolve_ref(self.repo.refs(), stored);
            end.is_ok_and(|end| end.oid.is_some())
        });
        let default = config.string("checkout.defaultremote")?;
        let preferred = found
            .iter()
            .find(|(remote, _)| Some(&remote[..]) == default);
        if let Some((_, stored)) = preferred {
            return Ok(Some(stored.clone()));
        }
        if found.len() > 1 {
            if self.advises("checkoutambiguousremotebranchname")? {
                let example = names.shorten_ref(&found[0].1, true)?;
                self.hint(
                    "checkoutAmbiguousRemoteBranchName",
                    &format!(
                        "If you meant to check out a remote tracking branch on, e.g. 'origin',\n\
                         you can do so by fully qualifying the name with the --track option:\n\
                         \n    ink switch --track {}\n\n\
                         If you'd like to always have checkouts of an ambiguous <name> prefer\n\
                         one remote, e.g. the 'origin' remote, consider setting\n\
                         checkout.defaultRemote=origin in your config.",
                        text(&example)
                    ),
                );
            }
            let (name, count) = (text(name), found.len());
            return Err(
                format!("'{name}' matched multiple ({count}) remote tracking branches").into(),
            );
        }
        Ok(found.pop().map(|(_, stored)| stored))
    }

    /// `validate_new_branchname`
    fn check_new_branch(&self, names: &mut RepoNames, name: Vec<u8>) -> Fallible<NewBranch> {
        let full = match names.branch_ref(&name) {
            Err(NameError::InvalidRefName { .. }) => {
                let mut hint = "See 'git help check-ref-format'".to_owned();
                if self.config().value("advice.refsyntax").is_none() {
                    let command = "git config set advice.refSyntax false";
                    hint += &format!("\nhint: Disable this message with \"{command}\"");
                }
                let error = format!("'{}' is not a valid branch name", text(&name));
                return Err(self.with_hint(error, "refsyntax", &hint)?);
            }
            result => result?,
        };
        let exists = self.repo.read_ref(&full)?.is_some();
        let name = full[BRANCHES.len()..].to_vec();
        if exists && self.args.force_create.is_none() {
            let name = text(&name);
            return Err(format!("a branch named '{name}' already exists").into());
        }
        let orphan = self.args.orphan.is_some();
        Ok(NewBranch {
            name,
            exists,
            orphan,
        })
    }

    /// Refuse options that contradict each other.
    fn check_options(&self, new: Option<&NewBranch>, target: Option<&Target>) -> Fallible<()> {
        let args = self.args;
        let cannot = |a: &str, b: &str| Err(format!("'{a}' cannot be used with '{b}'").into());
        let has_track = args.track || args.no_track;
        if args.detach && new.is_some() {
            return cannot("--detach", "-b/-B/--orphan");
        }
        if args.orphan.is_some() && has_track {
            return cannot("--orphan", "-t");
        }
        if args.orphan.is_some() && target.is_some() {
            return Err("'--orphan' cannot take <start-point>".into());
        }
        if args.detach && has_track {
            return cannot("--detach", "-t");
        }
        if target.is_none() && new.is_none() && !args.detach {
            return Err("missing branch or commit argument".into());
        }
        Ok(())
    }

    /// `die_expecting_a_branch`
    fn expected_branch(&self, names: &mut RepoNames, target: &Target) -> Fallible<Box<dyn Error>> {
        let refs = names.dwim_ref(&target.name)?;
        let what = match refs.as_slice() {
            [only] => {
                let full = &only.target;
                let tag = full.strip_prefix(b"refs/tags/");
                let remote = full.strip_prefix(b"refs/remotes/");
                match (tag, remote) {
                    (Some(tag), _) => format!("tag '{}'", text(tag)),
                    (_, Some(remote)) => format!("remote branch '{}'", text(remote)),
                    _ => format!("'{}'", text(full)),
                }
            }
            _ => format!("commit '{}'", text(&target.name)),
        };
        self.with_hint(
            format!("a branch is expected, got {what}"),
            "suggestdetachinghead",
            "If you want to detach HEAD at the commit, try again with the --detach option.",
        )
    }

    /// `die_if_some_operation_in_progress`
    fn check_operations(&self) -> Fallible<()> {
        let git_dir = &self.found.git_dir;
        if let Some(operation) = Operation::find(git_dir)? {
            let (what, command) = match operation {
                Operation::Merge => ("while merging", "merge"),
                Operation::Am => ("in the middle of an am session", "am"),
                Operation::Rebase => ("while rebasing", "rebase"),
                Operation::CherryPick => ("while cherry-picking", "cherry-pick"),
                Operation::Revert => ("while reverting", "revert"),
            };
            return Err(format!(
                "cannot switch branch {what}\n\
                 Consider \"git {command} --quit\" or \"git worktree add\"."
            )
            .into());
        }
        if is_bisecting(git_dir)? {
            report!("warning: you are switching branch while bisecting");
        }
        Ok(())
    }

    fn read_head(&self) -> Fallible<Old> {
        let head = resolve_ref(self.repo.refs(), b"HEAD")?;
        Ok(Old {
            branch: Some(head.name).filter(|name| name != b"HEAD"),
            commit: head.oid,
        })
    }

    /// `die_if_switching_to_a_branch_in_use`
    fn check_other_worktrees(&self, old: &Old, branch: &[u8]) -> Fallible<()> {
        if self.args.ignore_other_worktrees || old.branch.as_deref() == Some(branch) {
            return Ok(());
        }
        match worktree_using(&self.found.common_dir, branch)? {
            Some(path) => {
                let name = text(branch.strip_prefix(BRANCHES).unwrap_or(branch));
                let path = path.display();
                Err(format!("'{name}' is already used by worktree at '{path}'").into())
            }
            None => Ok(()),
        }
    }

    /// `switch_branches`
    fn switch(
        &self,
        names: &mut RepoNames,
        excludes: &Excludes,
        old: &Old,
        target: Option<Target>,
        new: Option<NewBranch>,
    ) -> Outcome {
        let is_orphan = new.as_ref().is_some_and(|new| new.orphan);
        let commit = match (&target, old.commit) {
            _ if is_orphan => None,
            (Some(target), _) => Some(target.commit),
            (None, Some(commit)) => Some(commit),
            (None, None) => return Err("You are on a branch yet to be born".into()),
        };
        let start = target.as_ref().map_or(&b"HEAD"[..], |target| &target.name);
        // Git finds out about problems with this when the files have changed.
        let upstream = match &new {
            Some(new) if !new.orphan => self.upstream(names, new, start)?,
            _ => None,
        };

        let mut all_written = true;
        if is_orphan || target.is_some() {
            let ref_name = target
                .as_ref()
                .and_then(|target| target.ref_name.as_deref());
            match self.switch_files(excludes, old, commit, ref_name)? {
                Some(written) => all_written = written,
                None => return Ok(ExitCode::from(128)),
            }
        }
        if let (false, None, Some(left)) = (self.args.quiet, &old.branch, old.commit)
            && commit != Some(left)
        {
            self.describe_left_commit(names, left, commit)?;
        }
        self.update_refs(names, old, target, new.as_ref(), commit, upstream)?;

        let null = self.repo.hash_algo().null_oid();
        let ids = [old.commit, commit].map(|oid| oid.unwrap_or(null).to_string());
        let input = HookInput::new([&ids[0], &ids[1], "1"]);
        let hook = run_hooks(self.hooks.as_deref(), "post-checkout", input);
        Ok(match all_written && !hook.failed {
            true => ExitCode::SUCCESS,
            false => ExitCode::FAILURE,
        })
    }

    /// `merge_working_tree`: change the index and the files. Returns whether all
    /// of them could be written, or `None` if nothing was changed.
    fn switch_files(
        &self,
        excludes: &Excludes,
        old: &Old,
        commit: Option<ObjectId>,
        ref_name: Option<&[u8]>,
    ) -> Fallible<Option<bool>> {
        let repo = self.repo;
        let tree = |commit: Option<ObjectId>| commit.map(|oid| tree_of(repo, &oid)).transpose();
        let local_changes = match (self.args.force, self.args.discard_changes) {
            (true, _) => LocalChanges::DiscardAll,
            (_, true) => LocalChanges::Discard,
            _ => LocalChanges::Keep,
        };
        let (old_tree, new_tree) = (tree(old.commit)?, tree(commit)?);
        let prefix = self.found.prefix.as_deref().unwrap_or_default();
        let change = TreeSwitch {
            old: old_tree,
            new: new_tree,
            local_changes,
            excludes,
            keep_dir: prefix.strip_suffix(b"/").unwrap_or(prefix),
            ref_name,
            commit,
        };

        let lock = hold_locked_index(repo)?;
        let mut index =
            IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default())?;
        index.clear_resolve_undo();
        if local_changes == LocalChanges::Keep {
            let options = RefreshOptions {
                quiet: true,
                ..RefreshOptions::default()
            };
            let issues = index.refresh(repo, &options, |_| true);
            if index.is_unmerged() {
                let lines = issues.iter().map(|issue| issue.message(false));
                let lines = lines.flat_map(|line| [line, b"\n".to_vec()].concat());
                print(&lines.collect::<Vec<_>>());
                let message = "error: you need to resolve your current index first";
                return Err(Abort(message.into()).into());
            }
        }
        let problems = match change.apply(repo, &mut index) {
            Err(CheckoutError::Rejected(rejected)) => {
                let advises = self.advises("commitbeforemerge")?;
                let message = explain(&rejected, advises);
                if local_changes == LocalChanges::Keep {
                    return Err(Abort(message).into());
                }
                // Git names only one path, but exits like this.
                report!("{message}");
                return Ok(None);
            }
            result => result?,
        };
        for problem in &problems {
            let (path, reason) = (text(&problem.path), &problem.reason);
            match problem.kind {
                ProblemKind::NotWritten => {
                    report!("error: unable to create file {path}: {reason}");
                }
                ProblemKind::NotRemoved => {
                    report!("warning: unable to remove '{path}': {reason}")
                }
                ProblemKind::NotFiltered => report!("error: {path}: {reason}"),
            }
        }
        if !index.cache_tree_fully_valid(repo)? {
            let options = WriteTreeOptions {
                mode: WriteTreeMode::Repair,
                ..WriteTreeOptions::default()
            };
            // It only makes later commands faster.
            let _ = index.update_cache_tree(repo, &options);
        }
        index.write_locked(repo, lock, &WriteOptions::default())?;
        index_changed(self.hooks.as_deref(), true, false);
        if let (LocalChanges::Keep, false, Some(tree)) = (local_changes, self.args.quiet, new_tree)
        {
            self.show_local_changes(&index, &tree)?;
        }
        let mut kinds = problems.iter().map(|problem| problem.kind);
        Ok(Some(!kinds.any(|kind| kind == ProblemKind::NotWritten)))
    }

    fn show_local_changes(&self, index: &IndexState, tree: &ObjectId) -> Fallible<()> {
        let quote = self.config().bool("core.quotepath")?.unwrap_or(true);
        let changes = local_changes(self.repo, index, tree)?;
        let lines = changes.iter().flat_map(|change| {
            let mut line = change.line(quote);
            line.push(b'\n');
            line
        });
        print(&lines.collect::<Vec<_>>());
        Ok(())
    }

    /// `dwim_branch_start` and `setup_tracking`: the upstream of a new branch.
    fn upstream(
        &self,
        names: &mut RepoNames,
        new: &NewBranch,
        start: &[u8],
    ) -> Fallible<Option<Upstream>> {
        let args = self.args;
        let tracking = &self.settings.tracking;
        let shown = text(start);
        let mut refs = names.dwim_ref(start)?;
        if refs.len() > 1 {
            return Err(format!("ambiguous object name: '{shown}'").into());
        }
        let branch = refs.pop().map(|found| found.target);
        let branch =
            branch.filter(|name| name.starts_with(BRANCHES) || tracking.is_tracking_ref(name));
        let Some(branch) = branch else {
            if args.track {
                return Err(format!(
                    "cannot set up tracking information; starting point '{shown}' is not a branch"
                )
                .into());
            }
            return Ok(None);
        };
        let when = match (args.track, args.no_track) {
            (true, _) => AutoTrack::Always,
            (_, true) => AutoTrack::Never,
            _ => AutoTrack::from_config(self.config())?,
        };
        if when == AutoTrack::Inherit {
            return Err(
                "branch.autoSetupMerge=inherit is not supported; use --track or \
                        --no-track"
                    .into(),
            );
        }
        let found = Upstream::of_start(tracking, self.config(), &new.name, &branch, when);
        let found = found.map_err(|error| -> Box<dyn Error> {
            match error {
                UpstreamError::Ambiguous(remotes) => {
                    let remotes: Vec<_> = remotes.iter().map(|remote| text(remote)).collect();
                    let (branch, remotes) = (text(&branch), remotes.join(", "));
                    let message = format!("not tracking: ambiguous information for ref '{branch}'");
                    format!("{message}\nThese remotes store something there: {remotes}").into()
                }
                UpstreamError::Config(error) => error.into(),
            }
        })?;
        if found
            .as_ref()
            .is_some_and(|found| found.is_itself(&new.name))
        {
            let name = text(&new.name);
            report!("warning: not setting branch '{name}' as its own upstream");
            return Ok(None);
        }
        Ok(found)
    }

    /// `update_refs_for_switch`
    fn update_refs(
        &self,
        names: &mut RepoNames,
        old: &Old,
        target: Option<Target>,
        new: Option<&NewBranch>,
        commit: Option<ObjectId>,
        upstream: Option<Upstream>,
    ) -> Fallible<()> {
        let start = target.as_ref().map_or(&b"HEAD"[..], |target| &target.name);
        let mut to = start.to_vec();
        let mut branch = target.as_ref().and_then(|target| target.branch.clone());
        if let Some(new) = new {
            if let (Some(commit), false) = (commit, new.orphan) {
                self.create_branch(new, commit, start)?;
            }
            if let Some(upstream) = upstream {
                self.save_upstream(new, &upstream)?;
            }
            to.clone_from(&new.name);
            branch = Some(full_name(&new.name));
        }

        let old_short = old.branch.as_deref();
        let old_short = old_short.and_then(|name| name.strip_prefix(BRANCHES));
        let from = match (old_short, old.commit) {
            (Some(name), _) => name.to_vec(),
            (None, Some(oid)) => oid.to_string().into_bytes(),
            (None, None) => b"(invalid)".to_vec(),
        };
        let message = [b"checkout: moving from ", &from[..], b" to ", &to].concat();
        match branch.filter(|_| !self.args.detach) {
            None => {
                let Some(commit) = commit else {
                    return Err("You are on a branch yet to be born".into());
                };
                let change = Change::Set(RefValue::Id(commit));
                let log = Some(self.log(message));
                let update = RefUpdate::new("HEAD", change, log);
                self.repo.update_refs(&[RefUpdate {
                    follow: false,
                    ..update
                }])?;
                let commit = describe(self.repo, names, &commit)?;
                self.tell(&format!("HEAD is now at {commit}"));
            }
            Some(branch) => {
                self.set_head(&to, message)?;
                let is_same = old.branch.as_ref() == Some(&branch);
                let what = match (is_same, new) {
                    (true, Some(_)) => "Reset branch",
                    (true, None) => "Already on",
                    (_, Some(new)) if new.exists => "Switched to and reset branch",
                    (_, Some(_)) => "Switched to a new branch",
                    (_, None) => "Switched to branch",
                };
                self.tell(&format!("{what} '{}'", text(&to)));
                self.drop_old_reflog(old, &branch)?;
                remove_branch_state(&self.found.git_dir);
                if !self.args.quiet && commit.is_some() {
                    self.report_tracking(names, &to, commit)?;
                }
                return Ok(());
            }
        }
        remove_branch_state(&self.found.git_dir);
        Ok(())
    }

    /// `create_branch`
    fn create_branch(&self, new: &NewBranch, commit: ObjectId, start: &[u8]) -> Fallible<()> {
        let action: &[u8] = match new.exists {
            true => b"branch: Reset to ",
            false => b"branch: Created from ",
        };
        let log = RefLog {
            committer: self.committer.clone(),
            message: [action, start].concat(),
            create: false,
        };
        let change = Change::Set(RefValue::Id(commit));
        let update = RefUpdate::new(full_name(&new.name), change, Some(log));
        let expected = match new.exists {
            true => Expected::Any,
            false => Expected::Missing,
        };
        Ok(self.repo.update_refs(&[update.expecting(expected)])?)
    }

    fn save_upstream(&self, new: &NewBranch, upstream: &Upstream) -> Fallible<()> {
        let path = self.found.common_dir.join("config");
        let options = LockOptions::for_repository(self.repo);
        upstream.save(&path, &new.name, &options).map_err(|error| {
            let name = text(&new.name);
            format!("the branch '{name}' was made, but not its upstream: {error}")
        })?;
        if !self.args.quiet {
            let (name, upstream_name) = (text(&new.name), text(&upstream.short_name()));
            let how = if upstream.rebase { " by rebasing" } else { "" };
            let line = format!("branch '{name}' set up to track '{upstream_name}'{how}.\n");
            print(line.as_bytes());
        }
        Ok(())
    }

    /// Make `HEAD` point to a branch.
    fn set_head(&self, short_name: &[u8], message: Vec<u8>) -> Fallible<()> {
        let change = Change::Set(RefValue::Symbolic(full_name(short_name)));
        let update = RefUpdate::new("HEAD", change, Some(self.log(message)));
        Ok(self.repo.update_refs(&[RefUpdate {
            follow: false,
            ..update
        }])?)
    }

    fn log(&self, message: Vec<u8>) -> RefLog {
        let action = std::env::var_os("GIT_REFLOG_ACTION");
        RefLog {
            committer: self.committer.clone(),
            message: action.map_or(message, |action| bytes(&action)),
            create: false,
        }
    }

    /// Delete the reflog of a branch that was left before it had a commit.
    fn drop_old_reflog(&self, old: &Old, branch: &[u8]) -> Fallible<()> {
        let Some(name) = old.branch.as_ref().filter(|name| *name != branch) else {
            return Ok(());
        };
        if old.commit.is_none() && self.repo.read_reflog(name)?.is_some() {
            let update = RefUpdate::new(name.clone(), Change::Delete, None);
            self.repo.update_refs(&[update])?;
        }
        Ok(())
    }

    /// `orphaned_commit_warning`: say what a detached `HEAD` was at, and which
    /// commits can no longer be found.
    fn describe_left_commit(
        &self,
        names: &mut RepoNames,
        left: ObjectId,
        commit: Option<ObjectId>,
    ) -> Fallible<()> {
        let refs = self.repo.list_refs(b"refs/")?.refs;
        let mut kept: Vec<_> = commit.into_iter().collect();
        for entry in refs {
            let Ok(end) = resolve_ref(self.repo.refs(), &entry.name) else {
                continue;
            };
            // Refs can also lead to trees and blobs.
            let peeled = end
                .oid
                .map(|oid| names.peel(&oid, Some(ObjectType::Commit)));
            kept.extend(peeled.and_then(Result::ok));
        }
        let lost = names.only_reachable_from(&left, &kept)?;
        if lost.is_empty() {
            let commit = describe(self.repo, names, &left)?;
            self.tell(&format!("Previous HEAD position was {commit}"));
            return Ok(());
        }
        // One more is shown rather than counted.
        let shown = match lost.len() {
            len if len == SHOWN_COMMITS + 1 => len,
            len => len.min(SHOWN_COMMITS),
        };
        let mut lines = String::new();
        for oid in &lost[..shown] {
            lines += &format!("  {}\n", describe(self.repo, names, oid)?);
        }
        if lost.len() > shown {
            lines += &format!(" ... and {} more.\n", lost.len() - shown);
        }
        let (s, them) = if lost.len() == 1 {
            ("", "it")
        } else {
            ("s", "them")
        };
        report!(
            "Warning: you are leaving {} commit{s} behind, not connected to\n\
             any of your branches:\n\n{lines}",
            lost.len()
        );
        if self.advises("detachedhead")? {
            let id = names.abbreviate(&left, None)?;
            eprintln!(
                "If you want to keep {them} by creating a new branch, this may be a good time\n\
                 to do so with:\n\n git branch <new-branch-name> {id}\n"
            );
        }
        Ok(())
    }

    /// `format_tracking_info`: compare a branch with its upstream.
    fn report_tracking(
        &self,
        names: &mut RepoNames,
        branch: &[u8],
        commit: Option<ObjectId>,
    ) -> Fallible<()> {
        let Ok(full) = names.upstream(branch) else {
            return Ok(());
        };
        let upstream = text(&names.shorten_ref(&full, false)?);
        let hints = self.advises("statushints")?;
        let hint = |hint: &str| match hints {
            true => format!("  (use {hint})\n"),
            false => String::new(),
        };
        let theirs = resolve_ref(self.repo.refs(), &full).ok();
        let theirs = theirs.and_then(|end| end.oid);
        let theirs = theirs.and_then(|oid| names.peel(&oid, Some(ObjectType::Commit)).ok());
        let (Some(ours), Some(theirs)) = (commit, theirs) else {
            let hint = hint("\"git branch --unset-upstream\" to fixup");
            let line = format!("Your branch is based on '{upstream}', but the upstream is gone.\n");
            print((line + &hint).as_bytes());
            return Ok(());
        };
        let ahead = names.only_reachable_from(&ours, &[theirs])?.len();
        let behind = names.only_reachable_from(&theirs, &[ours])?.len();
        let s = |count| if count == 1 { "" } else { "s" };
        let report = match (ahead, behind) {
            (0, 0) => format!("Your branch is up to date with '{upstream}'.\n"),
            (_, 0) => format!(
                "Your branch is ahead of '{upstream}' by {ahead} commit{}.\n{}",
                s(ahead),
                hint("\"git push\" to publish your local commits")
            ),
            (0, _) => format!(
                "Your branch is behind '{upstream}' by {behind} commit{}, and can be \
                 fast-forwarded.\n{}",
                s(behind),
                hint("\"git pull\" to update your local branch")
            ),
            _ => format!(
                "Your branch and '{upstream}' have diverged,\n\
                 and have {ahead} and {behind} different commit{} each, respectively.\n{}",
                s(ahead + behind),
                hint("\"git pull\" if you want to integrate the remote branch with yours")
            ),
        };
        print(report.as_bytes());
        Ok(())
    }

    /// Print something that is not an error, but like git to standard error.
    fn tell(&self, line: &str) {
        if !self.args.quiet {
            eprintln!("{line}");
        }
    }

    /// `advice_enabled`
    ///
    /// * `name`: the setting below `advice`, in lower case.
    fn advises(&self, name: &str) -> Fallible<bool> {
        let value = self.config().bool(&format!("advice.{name}"))?;
        Ok(value.unwrap_or(true))
    }

    /// `advise_if_enabled`, without looking whether it is.
    ///
    /// * `name`: the setting below `advice`, as git writes it.
    fn hint(&self, name: &str, hint: &str) {
        for line in hint.lines() {
            report!("{}", format!("hint: {line}").trim_end());
        }
        let key = format!("advice.{}", name.to_ascii_lowercase());
        if self.config().value(&key).is_none() {
            report!("hint: Disable this message with \"git config set advice.{name} false\"");
        }
    }

    /// An error with a hint after it, if that is not turned off.
    fn with_hint(&self, error: String, name: &str, hint: &str) -> Fallible<Box<dyn Error>> {
        Ok(match self.advises(name)? {
            true => format!("{error}\nhint: {hint}").into(),
            false => error.into(),
        })
    }
}

/// `describe_detached_head`: the short ID and the subject of a commit.
fn describe(repo: &Repository, names: &RepoNames, oid: &ObjectId) -> Fallible<String> {
    let commit = read_commit(repo, oid)?;
    let subject = commit.map_or_else(Vec::new, |commit| commit.subject());
    Ok(format!(
        "{} {}",
        names.abbreviate(oid, None)?,
        text(&subject)
    ))
}

/// `display_error_msgs`
fn explain(rejected: &Rejected, advises: bool) -> String {
    let list = |obstacle: Obstacle| {
        let paths = rejected.get(&obstacle).into_iter().flatten();
        paths
            .map(|path| format!("\t{}\n", text(path)))
            .collect::<String>()
    };
    let errors = rejected.keys().map(|&obstacle| {
        let (what, advice) = match obstacle {
            Obstacle::StagedChanges | Obstacle::LocalChanges => (
                "Your local changes to the following files would be overwritten by checkout:",
                "Please commit your changes or stash them before you switch branches.",
            ),
            Obstacle::DirectoryNotClean => (
                "Updating the following directories would lose untracked files in them:",
                "",
            ),
            Obstacle::KeptDirectory => ("Refusing to remove the current working directory:", ""),
            Obstacle::UntrackedOverwritten => (
                "The following untracked working tree files would be overwritten by checkout:",
                "Please move or remove them before you switch branches.",
            ),
            Obstacle::UntrackedRemoved => (
                "The following untracked working tree files would be removed by checkout:",
                "Please move or remove them before you switch branches.",
            ),
        };
        let advice = if advises { advice } else { "" };
        format!("error: {what}\n{}{advice}\n", list(obstacle))
    });
    errors.collect::<String>() + "Aborting"
}

/// Print to standard output. The switch goes on, even if nobody reads this.
fn print(data: &[u8]) {
    let _ = stdout().write_all(data).and_then(|()| io::stdout().flush());
}

fn full_name(short: &[u8]) -> Vec<u8> {
    [BRANCHES, short].concat()
}

fn bytes(text: &OsString) -> Vec<u8> {
    text.as_encoded_bytes().to_vec()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
