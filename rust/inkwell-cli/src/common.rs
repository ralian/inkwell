//! What several commands need.

use std::error::Error;
use std::ffi::OsString;
use std::path::Path;

use inkwell::commit_reach::read_commit;
use inkwell::hash::ObjectId;
use inkwell::hook::{HookInput, HookRun, Hooks};
use inkwell::pathspec::{GlobalMagic, Pathspec};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

use crate::color::{self, report};

/// Find the repository of the current directory. Its `color.ui` counts from
/// now on.
pub fn discover() -> Result<(SetupEnv, Discovered), Box<dyn Error>> {
    let env = SetupEnv::from_vars(|name| std::env::var_os(name))?;
    let found = Discovered::find(Path::new("."), &env)?;
    color::set_config(&found.config)?;
    Ok((env, found))
}

/// The hooks of a repository, with a hint about files that are not executable.
///
/// * `events`: the events at which the command runs hooks.
pub fn open_hooks(
    found: &Discovered,
    env: &SetupEnv,
    events: &[&str],
) -> Result<Hooks, Box<dyn Error>> {
    let hooks = Hooks::from_config(found, &env.config)?;
    if found.config.bool("advice.ignoredhook")?.unwrap_or(true) {
        for file in events.iter().filter_map(|event| hooks.ignored_file(event)) {
            let file = hooks.relative(&file).display();
            report!(
                "hint: The '{file}' hook was ignored because it's not set as executable.\n\
                 hint: You can disable this warning with `git config set advice.ignoredHook false`."
            );
        }
    }
    Ok(hooks)
}

/// Run the hooks of an event, if they are wanted.
pub fn run_hooks(hooks: Option<&Hooks>, event: &str, input: HookInput) -> HookRun {
    let run = hooks.map_or_else(HookRun::default, |hooks| hooks.run(event, input));
    let problems = run.problems.iter();
    problems.for_each(|problem| report!("error: {problem}"));
    run
}

/// Tell the hooks that the index was written. They cannot object.
///
/// * `worktree`: whether files were changed with it.
/// * `skip_worktree`: whether files may have been marked as not being in the
///   work tree, or no longer.
pub fn index_changed(hooks: Option<&Hooks>, worktree: bool, skip_worktree: bool) {
    let flags = [worktree, skip_worktree].map(|flag| if flag { "1" } else { "0" });
    run_hooks(hooks, "post-index-change", HookInput::new(flags));
}

/// Fail in a sparse checkout, whose patterns are not ported.
pub fn refuse_sparse_checkout(found: &Discovered) -> Result<(), Box<dyn Error>> {
    if found.config.bool("core.sparsecheckout")?.unwrap_or(false) {
        return Err("core.sparseCheckout is set, but sparse checkouts are not supported".into());
    }
    Ok(())
}

/// Read the pathspecs of the command line.
pub fn parse_pathspec(
    specs: &[OsString],
    repo_worktree: &Path,
    found: &Discovered,
) -> Result<Pathspec, Box<dyn Error>> {
    let specs: Vec<_> = specs.iter().map(|spec| spec.as_encoded_bytes()).collect();
    let prefix = found.prefix.as_deref().unwrap_or_default();
    let global = GlobalMagic::from_vars(|name| std::env::var_os(name))?;
    Ok(Pathspec::parse(&specs, prefix, repo_worktree, global)?)
}

/// The tree of a commit.
pub fn tree_of(repo: &Repository, oid: &ObjectId) -> Result<ObjectId, Box<dyn Error>> {
    let commit = read_commit(repo, oid)?;
    let commit = commit.ok_or_else(|| format!("could not parse commit {oid}"))?;
    Ok(commit.tree)
}
