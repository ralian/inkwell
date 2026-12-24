//! `ink stage`, from `builtin/add.c`.

use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write, stdout};
use std::path::Path;
use std::process::ExitCode;

use inkwell::attr::AttrFiles;
use inkwell::convert::EolChange;
use inkwell::dir::{Excludes, Untracked, find_untracked};
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::pathspec::{Pathspec, Seen};
use inkwell::read_cache::{
    AddFileOptions, AddOutcome, CE_SKIP_WORKTREE, IndexRepository, IndexState, ReadOptions,
    WriteOptions,
};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};
use inkwell::stage::{FileChange, changed_files};

use crate::Outcome;
use crate::common::{index_changed, open_hooks, parse_pathspec, refuse_sparse_checkout};

/// Put changes into the index, for the next commit.
///
/// Removed files are staged too. Files that need `ident` or another encoding, and
/// submodules that are checked out, are not supported.
#[derive(clap::Args)]
pub struct Args {
    /// What to stage: files, directories or patterns
    #[arg(value_name = "PATHSPEC")]
    pathspec: Vec<OsString>,
    /// Stage everything, if no pathspec is given
    #[arg(short = 'A', long, conflicts_with = "update")]
    all: bool,
    /// Stage only files that are already in the index
    #[arg(short, long)]
    update: bool,
    /// Stage ignored files too
    #[arg(short, long)]
    force: bool,
    /// Record only that new files will be staged later
    #[arg(short = 'N', long)]
    intent_to_add: bool,
    /// Go on if a file cannot be staged
    #[arg(long)]
    ignore_errors: bool,
    /// Print what would be staged, and change nothing
    #[arg(short = 'n', long)]
    dry_run: bool,
    /// Print what is staged
    #[arg(short, long)]
    verbose: bool,
    /// Go without the post-index-change hook. Git has no such option
    #[arg(long)]
    no_hooks: bool,
}

/// Stage files.
pub fn run(args: &Args) -> Outcome {
    let env = SetupEnv::from_vars(|name| std::env::var_os(name))?;
    let found = Discovered::find(Path::new("."), &env)?;
    let repo = found.open()?;
    if args.pathspec.is_empty() && !args.all && !args.update {
        eprintln!(
            "Nothing specified, nothing staged.\nTo stage everything here, use 'ink stage .'"
        );
        return Ok(ExitCode::SUCCESS);
    }
    refuse_sparse_checkout(&found)?;
    let hooks = (!args.no_hooks && !args.dry_run)
        .then(|| open_hooks(&found, &env, &["post-index-change"]))
        .transpose()?;

    let lock = (!args.dry_run).then(|| hold_locked_index(&repo));
    let lock = lock.transpose()?;
    let pathspec = parse_pathspec(&args.pathspec, repo.worktree(), &found)?;
    pathspec.check_symlinks(repo.worktree())?;
    let index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default())?;
    let prefix = found.prefix.as_deref().unwrap_or_default();
    if let Some(submodule) = index.submodule_of(prefix) {
        let submodule = String::from_utf8_lossy(&submodule.name).into_owned();
        return Err(format!("in unpopulated submodule '{submodule}'").into());
    }
    pathspec.check_submodules(&index)?;

    let mut seen = Seen::default();
    let untracked = if args.update {
        Untracked::default()
    } else {
        let excludes = Excludes::from_config(&found.config, &env.config)?;
        let excludes = (!args.force).then_some(&excludes);
        find_untracked(&repo, &index, &pathspec, excludes, &mut seen)?
    };
    for (path, error) in &untracked.problems {
        eprintln!("warning: could not read '{}': {error}", path.display());
    }
    let skips_some = check_matches(args, &repo, &index, &pathspec, seen)?;
    let changes = changed_files(&repo, &index, &pathspec)?;

    let mut stager = Stager {
        args,
        repo: &repo,
        index,
        ignore_errors: args.ignore_errors || ignores_errors(&found)?,
        failed: skips_some,
    };
    changes.iter().try_for_each(|change| match change {
        FileChange::Modified(path) => stager.add(path),
        FileChange::Deleted(path) => stager.remove(path),
    })?;
    if !untracked.ignored.is_empty() {
        eprintln!("These paths are ignored by a .gitignore file or the like:");
        let ignored = untracked.ignored.iter();
        ignored.for_each(|path| eprintln!("{}", String::from_utf8_lossy(path)));
        eprintln!("Use -f to stage them.");
        stager.failed = true;
    }
    let mut new_files = untracked.paths.iter();
    new_files.try_for_each(|path| stager.add(path))?;

    if let Some(lock) = lock {
        let options = WriteOptions {
            skip_if_unchanged: true,
        };
        if stager.index.write_locked(&repo, lock, &options)? {
            index_changed(hooks.as_ref(), false, false);
        }
    }
    Ok(if stager.failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// `add.ignoreErrors`, which has an older name.
fn ignores_errors(found: &Discovered) -> Result<bool, Box<dyn Error>> {
    let value = found.config.bool("add.ignoreerrors")?;
    let old = found.config.bool("add.ignore-errors")?;
    Ok(value.or(old).unwrap_or(false))
}

/// Fail if a pathspec matches nothing. Returns whether one matches only files
/// that are marked as not being in the work tree, which are left alone.
///
/// * `seen`: the pathspecs that match new files.
fn check_matches(
    args: &Args,
    repo: &Repository,
    index: &IndexState,
    pathspec: &Pathspec,
    seen: Seen,
) -> Result<bool, Box<dyn Error>> {
    let mut seen = seen;
    let (skipped, present): (Vec<_>, Vec<_>) = index
        .entries()
        .iter()
        .partition(|entry| entry.has(CE_SKIP_WORKTREE));
    let mut files = AttrFiles::new(repo, index);
    for entry in present {
        pathspec.matches_entry(entry, &mut files, &mut seen)?;
    }
    let mut seen_anywhere = seen.clone();
    for entry in skipped {
        pathspec.matches_entry(entry, &mut files, &mut seen_anywhere)?;
    }

    let shown = String::from_utf8_lossy;
    if let Some(spec) = pathspec.missing(&seen_anywhere, repo.worktree()).first() {
        return Err(format!("pathspec '{}' did not match any files", shown(spec)).into());
    }
    let unmatched: Vec<_> = pathspec.unmatched(&seen_anywhere).collect();
    if let Some(spec) = unmatched.first().filter(|_| args.update) {
        return Err(format!(
            "pathspec '{}' did not match any file(s) known to git",
            shown(spec)
        )
        .into());
    }
    let only_skipped = pathspec.unmatched(&seen);
    let only_skipped = only_skipped.filter(|spec| !unmatched.contains(spec));
    let only_skipped: Vec<_> = only_skipped.map(shown).collect();
    if !only_skipped.is_empty() {
        eprintln!(
            "These pathspecs match only files that are marked with skip-worktree, which are not \
             staged:\n{}",
            only_skipped.join("\n")
        );
    }
    Ok(!only_skipped.is_empty())
}

struct Stager<'a> {
    args: &'a Args,
    repo: &'a Repository,
    index: IndexState,
    ignore_errors: bool,
    /// Whether something could not be staged.
    failed: bool,
}

impl Stager<'_> {
    fn add(&mut self, path: &[u8]) -> io::Result<()> {
        let options = AddFileOptions {
            pretend: self.args.dry_run,
            intent_to_add: self.args.intent_to_add,
            renormalize: false,
        };
        match self.index.add_file(self.repo, path, &options) {
            Ok(added) => {
                if let Some((old, new)) = added.eol_change.map(EolChange::names) {
                    let path = String::from_utf8_lossy(path);
                    eprintln!(
                        "warning: in the working copy of '{path}', {old} will be replaced by \
                         {new} the next time Git touches it"
                    );
                }
                if let Some(reason) = added.filter_error {
                    let path = String::from_utf8_lossy(path);
                    eprintln!("warning: '{path}' is staged without its filter: {reason}");
                }
                if added.outcome == AddOutcome::Added {
                    self.report("add", path);
                }
            }
            Err(error) if self.ignore_errors => {
                eprintln!("error: {error}");
                self.failed = true;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn remove(&mut self, path: &[u8]) -> io::Result<()> {
        self.report("remove", path);
        if !self.args.dry_run {
            self.index.remove_path(path)?;
        }
        Ok(())
    }

    fn report(&self, action: &str, path: &[u8]) {
        if self.args.verbose || self.args.dry_run {
            let line = [action.as_bytes(), b" '", path, b"'\n"].concat();
            // Staging goes on, even if nobody reads this.
            let _ = stdout().write_all(&line);
        }
    }
}
