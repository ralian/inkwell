//! `ink commit`, from `builtin/commit.c`.

use std::error::Error;
use std::ffi::OsString;
use std::io::{IsTerminal, Read, Write, stdin, stdout};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use inkwell::cache_tree::WriteTreeOptions;
use inkwell::commit::{
    Cleanup, NewCommit, comment_prefix, commented, commit_encoding, cut_line, strip_space,
    unfinished_operation,
};
use inkwell::commit_reach::read_commit;
use inkwell::date::current_time;
use inkwell::hash::ObjectId;
use inkwell::hook::find_hook;
use inkwell::ident::{Ident, IdentEnv, Role};
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::object::subject;
use inkwell::object_name::{NameSettings, Names};
use inkwell::odb::{ObjectType, hash_object};
use inkwell::read_cache::{IndexState, ReadOptions, RefreshOptions, WriteOptions};
use inkwell::refs::resolve_ref;
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

use crate::{Abort, Outcome, editor};

/// Record what is staged as a new commit.
///
/// Hooks and signing are not supported. If git would run a hook or sign the
/// commit, this fails unless an option says to go without.
#[derive(clap::Args)]
pub struct Args {
    /// The message. Each further one becomes a paragraph of its own. Without
    /// this or -F, an editor opens
    #[arg(short, long, value_name = "MESSAGE", conflicts_with = "file")]
    message: Vec<OsString>,
    /// Read the message from a file, or from standard input if it is `-`
    #[arg(short = 'F', long, value_name = "FILE")]
    file: Option<PathBuf>,
    /// What to remove from the message: strip, whitespace, verbatim, scissors
    /// or default
    #[arg(long, value_name = "MODE")]
    cleanup: Option<String>,
    /// Commit even if nothing changed
    #[arg(long)]
    allow_empty: bool,
    /// Commit even if the message is empty
    #[arg(long)]
    allow_empty_message: bool,
    /// Go without the pre-commit and commit-msg hooks
    #[arg(short, long)]
    no_verify: bool,
    /// Go without any hooks. Git has no such option
    #[arg(long)]
    no_hooks: bool,
    /// Do not sign the commit, whatever commit.gpgSign says
    #[arg(long)]
    no_gpg_sign: bool,
    /// Do not print a summary
    #[arg(short, long)]
    quiet: bool,
}

/// The hooks that `git commit` runs, and whether `--no-verify` skips them.
const HOOKS: [(&str, bool); 6] = [
    ("pre-commit", true),
    ("commit-msg", true),
    ("prepare-commit-msg", false),
    ("post-commit", false),
    ("post-index-change", false),
    ("reference-transaction", false),
];

/// Make a commit.
pub fn run(args: &Args) -> Outcome {
    let env = SetupEnv::from_vars(|name| std::env::var_os(name))?;
    let found = Discovered::find(Path::new("."), &env)?;
    let repo = found.open()?;
    check_supported(args, &env, &found)?;

    let config = &found.config;
    let ident_env = IdentEnv::from_vars(|name| std::env::var_os(name));
    let now = current_time();
    let author = Ident::new(Role::Author, config, &ident_env, now)?;
    let committer = Ident::new(Role::Committer, config, &ident_env, now)?;
    let encoding = commit_encoding(config)?;

    let head = resolve_ref(repo.refs(), b"HEAD")?.oid;
    let head_tree = head.map(|oid| tree_of(&repo, &oid)).transpose()?;
    let index = write_index(&repo)?;
    let unchanged = head_tree.map_or(index.is_empty, |tree| tree == index.tree);
    if unchanged && !args.allow_empty {
        return Err(Abort("nothing to commit: no changes are staged".into()).into());
    }

    let message = read_message(args, &found)?;
    let commit = NewCommit {
        tree: index.tree,
        parents: head.into_iter().collect(),
        author: &author,
        committer: &committer,
        encoding,
        message: &message,
    };
    let default = if head.is_some() {
        "commit"
    } else {
        "commit (initial)"
    };
    let action = std::env::var_os("GIT_REFLOG_ACTION").unwrap_or_else(|| default.into());
    let committed = commit.write_to_head(&repo, head, action.as_encoded_bytes())?;
    if committed.reencoded {
        eprintln!(
            "warning: the commit message was not valid UTF-8 and was taken for Latin-1.\n\
             Set i18n.commitEncoding to the encoding your project uses."
        );
    }
    if !args.quiet {
        let settings = NameSettings::from_config(repo.hash_algo(), config.entries())?;
        let id = Names::new(&repo, &settings).abbreviate(&committed.oid, None)?;
        // The stored message can differ in its encoding.
        let stored = read_commit(&repo, &committed.oid)?;
        let message = stored.map_or_else(Vec::new, |commit| commit.message);
        // The commit is made, even if nobody reads this.
        let _ = stdout().write_all(&summary(&found, &commit, &message, &id));
    }
    Ok(ExitCode::SUCCESS)
}

/// Fail if git would do something that is not ported.
fn check_supported(args: &Args, env: &SetupEnv, found: &Discovered) -> Result<(), Box<dyn Error>> {
    if let Some(file) = unfinished_operation(&found.git_dir)? {
        return Err(format!(
            "{file} exists: concluding a merge, cherry-pick, revert or squash is not \
             supported; use git commit"
        )
        .into());
    }
    let config = &found.config;
    if !args.no_gpg_sign && config.bool("commit.gpgsign")?.unwrap_or(false) {
        return Err(
            "commit.gpgSign is set, but signing is not supported; use --no-gpg-sign to commit \
             without a signature"
                .into(),
        );
    }
    let has_message = !args.message.is_empty() || args.file.is_some();
    if !has_message && config.value("commit.template").is_some() {
        return Err("commit.template is not supported; use -m or -F".into());
    }
    let worktree = found.worktree.as_deref().unwrap_or(&found.git_dir);
    let is_skipped = |verifies| args.no_hooks || args.no_verify && verifies;
    for (event, verifies) in HOOKS.into_iter().filter(|&(_, v)| !is_skipped(v)) {
        let hook = find_hook(event, &found.common_dir, worktree, config, &env.config)?;
        if let Some(hook) = hook {
            let option = if verifies {
                "--no-verify"
            } else {
                "--no-hooks"
            };
            return Err(format!(
                "the {event} hook ({hook}) cannot be run: hooks are not supported; use {option} \
                 to commit without it"
            )
            .into());
        }
    }
    Ok(())
}

fn tree_of(repo: &Repository, oid: &ObjectId) -> Result<ObjectId, Box<dyn Error>> {
    let commit = read_commit(repo, oid)?;
    let commit = commit.ok_or_else(|| format!("could not parse HEAD commit {oid}"))?;
    Ok(commit.tree)
}

/// What the index contains.
struct Staged {
    tree: ObjectId,
    /// Whether there is nothing in it.
    is_empty: bool,
}

/// `prepare_index`: refresh the index and write it as a tree.
fn write_index(repo: &Repository) -> Result<Staged, Box<dyn Error>> {
    let lock = hold_locked_index(repo)?;
    let mut index = IndexState::read(repo.hash_algo(), repo.index_file(), &ReadOptions::default())?;
    let options = RefreshOptions {
        quiet: true,
        ..RefreshOptions::default()
    };
    let unmerged = index.refresh(repo, &options, |_| true);
    if !unmerged.is_empty() {
        let lines = unmerged.iter().map(|issue| issue.message(true));
        let lines: Vec<_> = lines
            .map(|line| String::from_utf8_lossy(&line).into_owned())
            .collect();
        let lines = lines.join("\n");
        return Err(format!(
            "Committing is not possible because you have unmerged files.\n{lines}"
        )
        .into());
    }
    let tree = index.write_tree(repo, &WriteTreeOptions::default(), None)?;
    let options = WriteOptions {
        skip_if_unchanged: true,
    };
    index.write_locked(repo, lock, &options)?;
    Ok(Staged {
        tree,
        is_empty: tree == hash_object(repo.hash_algo(), ObjectType::Tree, b""),
    })
}

/// The message, cleaned up.
fn read_message(args: &Args, found: &Discovered) -> Result<Vec<u8>, Box<dyn Error>> {
    let config = &found.config;
    let given = given_message(args)?;
    let edits = given.is_none();
    let mode = match &args.cleanup {
        Some(mode) => mode.as_bytes(),
        None => config.string("commit.cleanup")?.unwrap_or(b"default"),
    };
    let cleanup = Cleanup::from_name(mode, edits)
        .ok_or_else(|| format!("Invalid cleanup mode {}", String::from_utf8_lossy(mode)))?;
    let comment = match comment_prefix(config)? {
        Some(comment) => comment,
        None if !edits && cleanup == Cleanup::Strip => {
            return Err("core.commentChar=auto is not supported with --cleanup=strip".into());
        }
        None => b"#",
    };

    let mut text = given.unwrap_or_default();
    if cleanup != Cleanup::Verbatim {
        text = strip_space(&text, None);
    }
    if edits {
        text.extend(instructions(args, found, cleanup, comment));
    }
    let file = found.git_dir.join("COMMIT_EDITMSG");
    let failed = |error| format!("could not use '{}': {error}", file.display());
    std::fs::write(&file, &text).map_err(failed)?;
    if edits {
        let worktree = found.worktree.as_deref().unwrap_or(&found.git_dir);
        editor::edit(&file, worktree, &found.index_file, config).map_err(|error| {
            let advice = "Please supply the message using either -m or -F option.";
            Abort(format!(
                "error: {error}
{advice}"
            ))
        })?;
        text = std::fs::read(&file).map_err(failed)?;
    }
    let message = cleanup.apply(&text, comment);
    if cleanup.is_empty(&message) && !args.allow_empty_message {
        return Err(Abort("Aborting commit due to empty commit message.".into()).into());
    }
    Ok(message)
}

/// The message of `-m` or `-F`.
fn given_message(args: &Args) -> Result<Option<Vec<u8>>, Box<dyn Error>> {
    if let Some(file) = &args.file {
        if file.as_os_str() != "-" {
            let text = std::fs::read(file);
            let failed = |error| format!("could not read log file '{}': {error}", file.display());
            return Ok(Some(text.map_err(failed)?));
        }
        if stdin().is_terminal() {
            eprintln!("(reading log message from standard input)");
        }
        let mut text = Vec::new();
        stdin().read_to_end(&mut text)?;
        return Ok(Some(text));
    }
    let paragraphs = args.message.iter().map(|message| {
        let mut text = message.as_encoded_bytes().to_vec();
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.push(b'\n');
        }
        text
    });
    let joined = paragraphs.reduce(|mut text, paragraph| {
        if !text.is_empty() {
            text.push(b'\n');
        }
        text.extend(paragraph);
        text
    });
    Ok(joined)
}

/// What the editor shows below the message.
fn instructions(args: &Args, found: &Discovered, cleanup: Cleanup, comment: &[u8]) -> Vec<u8> {
    let prefix = String::from_utf8_lossy(comment);
    let intro = "Please enter the commit message for your changes. Lines starting";
    let hint = match (cleanup, args.allow_empty_message) {
        (Cleanup::Scissors, _) => String::new(),
        (Cleanup::Strip, true) => format!("{intro}\nwith '{prefix}' will be ignored.\n"),
        (Cleanup::Strip, false) => format!(
            "{intro}\nwith '{prefix}' will be ignored, and an empty message aborts the commit.\n"
        ),
        (_, allow_empty) => {
            let end = if allow_empty {
                ""
            } else {
                "An empty message aborts the commit.\n"
            };
            format!(
                "{intro}\nwith '{prefix}' will be kept; you may remove them yourself if you want \
                 to.\n{end}"
            )
        }
    };
    let cut = if cleanup == Cleanup::Scissors {
        cut_line(comment)
    } else {
        Vec::new()
    };
    let branch = match &found.branch {
        Some(branch) => [b"\nOn branch ", &branch[..], b"\n"].concat(),
        None => b"\nHEAD detached\n".to_vec(),
    };
    [
        &b"\n"[..],
        &cut,
        &commented(hint.as_bytes(), comment),
        &commented(&branch, comment),
    ]
    .concat()
}

/// `print_commit_summary`, without the statistics.
fn summary(found: &Discovered, commit: &NewCommit, message: &[u8], id: &str) -> Vec<u8> {
    let branch = found.branch.as_deref().unwrap_or(b"detached HEAD");
    let root = if commit.parents.is_empty() {
        " (root-commit)"
    } else {
        ""
    };
    let mut text = [b"[", branch, root.as_bytes(), b" ", id.as_bytes(), b"] "].concat();
    text.extend(subject(message));
    text.push(b'\n');
    if commit.author.person() != commit.committer.person() {
        text.extend([b" Author: ", &commit.author.person()[..], b"\n"].concat());
    }
    if !commit.committer.explicit {
        text.extend([b" Committer: ", &commit.committer.person()[..], b"\n"].concat());
        text.extend(
            b"Your name and email address were taken from your account and computer.\n\
              Set user.name and user.email if they are wrong.\n",
        );
    }
    text
}
