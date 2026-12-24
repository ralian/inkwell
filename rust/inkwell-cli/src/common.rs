//! What several commands need.

use std::error::Error;
use std::ffi::OsString;

use inkwell::commit_reach::read_commit;
use inkwell::hash::ObjectId;
use inkwell::hook::find_hook;
use inkwell::pathspec::{GlobalMagic, Pathspec};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

/// Fail if git would run a hook.
///
/// * `option`: the option that leaves the hook out.
pub fn refuse_hook(
    event: &str,
    option: &str,
    env: &SetupEnv,
    found: &Discovered,
) -> Result<(), Box<dyn Error>> {
    let worktree = found.worktree.as_deref().unwrap_or(&found.git_dir);
    let hook = find_hook(
        event,
        &found.common_dir,
        worktree,
        &found.config,
        &env.config,
    )?;
    hook.map_or(Ok(()), |hook| {
        Err(format!(
            "the {event} hook ({hook}) cannot be run: hooks are not supported; use {option} to \
             go without it"
        )
        .into())
    })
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
    repo_worktree: &std::path::Path,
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
    let commit = commit.ok_or_else(|| format!("could not parse HEAD commit {oid}"))?;
    Ok(commit.tree)
}
