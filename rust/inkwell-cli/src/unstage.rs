//! `ink unstage`: `git reset -- <pathspec>...`, from `builtin/reset.c`.

use std::error::Error;
use std::ffi::OsString;
use std::io::{Write, stdout};
use std::process::ExitCode;

use inkwell::hash::ObjectId;
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::pathspec::{GlobalMagic, Pathspec, Seen};
use inkwell::read_cache::{IndexRepository, IndexState, ReadOptions, RefreshOptions, WriteOptions};
use inkwell::refs::resolve_ref;
use inkwell::repository::Repository;
use inkwell::setup::Discovered;
use inkwell::stage::{reset_to_tree, staged_changes};

use crate::common::{
    discover, index_changed, open_hooks, parse_pathspec, refuse_sparse_checkout, tree_of,
};
use crate::{Abort, Outcome, prompt};

/// Take changes out of the index again, so that they are not committed.
///
/// The files themselves are not changed. The index gets what the last commit
/// has.
#[derive(clap::Args)]
pub struct Args {
    /// What to unstage: files, directories or patterns. Without any,
    /// everything
    #[arg(value_name = "PATHSPEC")]
    pathspec: Vec<OsString>,
    /// Choose the files from a list
    #[arg(short, long)]
    interactive: bool,
    /// List only unmerged files afterwards, not all that differ from the index
    #[arg(short, long)]
    quiet: bool,
    /// Go without the post-index-change hook. Git has no such option
    #[arg(long)]
    no_hooks: bool,
}

/// Unstage files.
pub fn run(args: &Args) -> Outcome {
    let (env, found) = discover()?;
    let repo = found.open()?;
    refuse_sparse_checkout(&found)?;
    let hooks = (!args.no_hooks)
        .then(|| open_hooks(&found, &env, &["post-index-change"]))
        .transpose()?;

    let mut pathspec = parse_pathspec(&args.pathspec, repo.worktree(), &found)?;
    let head = resolve_ref(repo.refs(), b"HEAD")?.oid;
    let tree = head.map(|oid| tree_of(&repo, &oid)).transpose()?;
    if args.interactive {
        let picked = pick(&repo, &found, tree.as_ref(), &pathspec)?;
        if picked.is_empty() {
            eprintln!("Nothing unstaged.");
            return Ok(ExitCode::SUCCESS);
        }
        let literal = GlobalMagic {
            literal: true,
            ..GlobalMagic::default()
        };
        pathspec = Pathspec::parse(&picked, b"", repo.worktree(), literal)?;
    }
    let lock = hold_locked_index(&repo)?;
    let mut index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default())?;
    let mut seen = Seen::default();
    reset_to_tree(&repo, &mut index, tree.as_ref(), &pathspec, &mut seen)?;
    let unmatched = pathspec.unmatched(&seen).map(|spec| {
        let spec = String::from_utf8_lossy(spec);
        format!("error: pathspec '{spec}' did not match any file(s) known to git")
    });
    let unmatched: Vec<_> = unmatched.collect();
    if !unmatched.is_empty() {
        return Err(Abort(unmatched.join("\n")).into());
    }

    let options = RefreshOptions {
        quiet: args.quiet,
        ..RefreshOptions::default()
    };
    let issues = index.refresh(&repo, &options, |_| true);
    // Like git, even if nothing changed.
    index.write_locked(&repo, lock, &WriteOptions::default())?;
    index_changed(hooks.as_ref(), false, true);
    let header =
        (!args.quiet && !issues.is_empty()).then(|| b"Unstaged changes after reset:".to_vec());
    let lines = issues.iter().map(|issue| issue.message(!args.quiet));
    let lines = header.into_iter().chain(lines);
    let text: Vec<_> = lines
        .flat_map(|line| [line, b"\n".to_vec()].concat())
        .collect();
    // The index is written, even if nobody reads this.
    let _ = stdout().write_all(&text);
    Ok(ExitCode::SUCCESS)
}

/// Let the user choose from what is staged.
fn pick(
    repo: &Repository,
    found: &Discovered,
    tree: Option<&ObjectId>,
    pathspec: &Pathspec,
) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    prompt::check_terminal()?;
    let index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default())?;
    let changes = staged_changes(repo, &index, tree, pathspec)?;
    prompt::pick_files("Unstage files", changes, &found.config)
}
