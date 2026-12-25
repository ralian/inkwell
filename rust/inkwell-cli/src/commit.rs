//! `ink commit`, from `builtin/commit.c`.

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Read, Write, stdin, stdout};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use inkwell::cache_tree::WriteTreeOptions;
use inkwell::commit::{
    Cleanup, NewCommit, Replaced, comment_prefix, commented, commit_encoding, cut_line,
    strip_space, unfinished_operation,
};
use inkwell::commit_reach::read_commit;
use inkwell::date::{DateFormat, current_time, show_date};
use inkwell::hash::ObjectId;
use inkwell::hook::{HookInput, HookRun, Hooks};
use inkwell::ident::{Ident, IdentEnv, IdentVars, Role};
use inkwell::lockfile::{LockRepository, hold_locked_index};
use inkwell::object::{date_of, subject};
use inkwell::object_name::{NameSettings, Names};
use inkwell::odb::{ObjectType, hash_object};
use inkwell::read_cache::{IndexState, ReadOptions, RefreshOptions, WriteOptions};
use inkwell::refs::{RefStore, resolve_ref};
use inkwell::repository::Repository;
use inkwell::setup::{Discovered, SetupEnv};

use crate::color::{GREEN, Stream, YELLOW, paint, report};
use crate::common::{discover, index_changed, open_hooks, run_hooks, tree_of};
use crate::{Abort, Outcome, editor};

/// Record what is staged as a new commit.
///
/// Signing is not supported. If git would sign the commit, this fails unless an
/// option says to go without.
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
    /// Replace the last commit, and keep its author and date. Its message is
    /// used unless there is another
    #[arg(long)]
    amend: bool,
    /// Do not open an editor, and use the message as it is
    #[arg(long)]
    no_edit: bool,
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

/// The events at which `git commit` runs hooks.
const EVENTS: [&str; 6] = [
    "pre-commit",
    "commit-msg",
    "prepare-commit-msg",
    "post-commit",
    "post-index-change",
    "reference-transaction",
];
/// Another one with `--amend`.
const POST_REWRITE: &str = "post-rewrite";
/// The events that `--no-verify` leaves out.
const VERIFY: [&str; 2] = ["pre-commit", "commit-msg"];

impl Args {
    /// `use_editor`: whether the user edits the message.
    fn edits(&self) -> bool {
        !self.no_edit && self.message.is_empty() && self.file.is_none()
    }
}

/// Make a commit.
pub fn run(args: &Args) -> Outcome {
    let (env, found) = discover()?;
    let mut repo = found.open()?;
    let head = resolve_ref(repo.refs(), b"HEAD")?.oid;
    let replaced = if args.amend {
        let oid = head.ok_or("You have nothing to amend.")?;
        let commit = Replaced::read(&repo, &oid)?;
        Some(commit.ok_or_else(|| format!("could not parse HEAD commit {oid}"))?)
    } else {
        None
    };
    check_supported(args, &found, &repo)?;

    let config = &found.config;
    let mut ident_env = IdentEnv::from_vars(|name| std::env::var_os(name));
    let now = current_time();
    let encoding = commit_encoding(config)?;
    if let Some(replaced) = &replaced {
        check_encoding(args, replaced, encoding)?;
        let vars = IdentVars::from_line(&replaced.author);
        let vars = vars.ok_or("commit 'HEAD' has a missing or malformed author line")?;
        ident_env.author = IdentVars {
            date: vars.date.or(ident_env.author.date),
            ..vars
        };
    }
    let author = Ident::new(Role::Author, config, &ident_env, now)?;
    let committer = Ident::new(Role::Committer, config, &ident_env, now)?;
    let mut hooks = CommitHooks::open(args, &found, &env)?;

    let parents = match &replaced {
        Some(replaced) => replaced.parents.clone(),
        None => head.into_iter().collect(),
    };
    let parent_tree = parents.first().map(|oid| tree_of(&repo, oid));
    let parent_tree = parent_tree.transpose()?;
    let mut index = write_index(&repo, &hooks)?;
    hooks.set_author(&author);
    if let Some(hooks) = &hooks.hooks {
        repo = repo.with_hooks(Arc::clone(hooks));
    }
    if hooks.run("pre-commit", &[])?.ran {
        // It may have staged something.
        index = Staged::read(&repo)?;
    }
    let unchanged = parent_tree.map_or(index.is_empty, |tree| tree == index.tree);
    if unchanged && !args.allow_empty && parents.len() < 2 {
        if args.amend {
            return Err(Abort(EMPTY_AMEND.into()).into());
        }
        return Err(Abort("nothing to commit: no changes are staged".into()).into());
    }

    let message = read_message(args, &found, &hooks, replaced.as_ref(), &author)?;
    let commit = NewCommit {
        tree: index.tree,
        parents,
        author: &author,
        committer: &committer,
        encoding,
        extra_headers: replaced
            .as_ref()
            .map_or(b"", |commit| &commit.extra_headers),
        message: &message,
    };
    let default = match head {
        Some(_) if args.amend => "commit (amend)",
        Some(_) => "commit",
        None => "commit (initial)",
    };
    let action = std::env::var_os("GIT_REFLOG_ACTION").unwrap_or_else(|| default.into());
    let committed = commit.write_to_head(&repo, head, action.as_encoded_bytes())?;
    if committed.reencoded {
        report!(
            "warning: the commit message was not valid UTF-8 and was taken for Latin-1.\n\
             Set i18n.commitEncoding to the encoding your project uses."
        );
    }
    // The commit is made, whatever this says.
    let _ = hooks.run("post-commit", &[]);
    if let Some(old) = head.filter(|_| args.amend) {
        // `commit_post_rewrite`
        let input = HookInput {
            stdin: format!("{old} {}\n", committed.oid).into_bytes(),
            ..HookInput::new(["amend"])
        };
        run_hooks(hooks.hooks.as_deref(), POST_REWRITE, input);
    }
    if !args.quiet {
        let settings = NameSettings::from_config(repo.hash_algo(), config.entries())?;
        let id = Names::new(&repo, &settings).abbreviate(&committed.oid, None)?;
        // The stored message can differ in its encoding.
        let stored = read_commit(&repo, &committed.oid)?;
        let message = stored.map_or_else(Vec::new, |commit| commit.message);
        // The commit is made, even if nobody reads this.
        let _ = stdout().write_all(&summary(
            &found,
            &commit,
            &message,
            &id,
            head.is_none(),
            args.amend,
        ));
    }
    Ok(ExitCode::SUCCESS)
}

/// `empty_amend_advice`
const EMPTY_AMEND: &str = "\
You asked to amend the most recent commit, but doing so would make
it empty. You can repeat your command with --allow-empty, or you can
remove the commit entirely with \"git reset HEAD^\".";

/// Fail if text that `--amend` keeps is in another encoding.
fn check_encoding(
    args: &Args,
    replaced: &Replaced,
    encoding: Option<&[u8]>,
) -> Result<(), Box<dyn Error>> {
    let keeps_message = args.message.is_empty() && args.file.is_none();
    let message = keeps_message.then_some(&replaced.message);
    let mut texts = [&replaced.author].into_iter().chain(message);
    if texts.any(|text| replaced.needs_conversion(text, encoding)) {
        let name = |encoding: Option<&[u8]>| {
            String::from_utf8_lossy(encoding.unwrap_or(b"UTF-8")).into_owned()
        };
        let (old, new) = (name(replaced.encoding.as_deref()), name(encoding));
        return Err(format!(
            "the last commit is in {old}, and converting it to {new} is not supported; use git \
             commit"
        )
        .into());
    }
    Ok(())
}

/// Fail if git would do something that is not ported.
fn check_supported(
    args: &Args,
    found: &Discovered,
    repo: &Repository,
) -> Result<(), Box<dyn Error>> {
    if let Some(file) = unfinished_operation(&found.git_dir)? {
        if args.amend {
            return Err(format!(
                "{file} exists: amending in the middle of a merge, cherry-pick, revert or squash \
                 is not supported"
            )
            .into());
        }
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
    // `init_copy_notes_for_rewrite`
    let refs = std::env::var_os("GIT_NOTES_REWRITE_REF");
    let has_refs = refs.map_or(config.value("notes.rewriteref").is_some(), |refs| {
        !refs.is_empty()
    });
    if args.amend
        && has_refs
        && config.bool("notes.rewrite.amend")?.unwrap_or(true)
        && !repo.list_refs(b"refs/notes/")?.refs.is_empty()
    {
        return Err(
            "notes.rewriteRef is set, but copying notes is not supported; set \
             notes.rewrite.amend to false to amend without that"
                .into(),
        );
    }
    let has_message = args.amend || !args.message.is_empty() || args.file.is_some();
    if !has_message && config.value("commit.template").is_some() {
        return Err("commit.template is not supported; use -m or -F".into());
    }
    Ok(())
}

/// `run_commit_hook`: the hooks, and what all of them get.
struct CommitHooks {
    /// `None` with `--no-hooks`.
    hooks: Option<Arc<Hooks>>,
    no_verify: bool,
    /// Also for the editor.
    env: Vec<(OsString, OsString)>,
    has_editor: bool,
}

impl CommitHooks {
    fn open(args: &Args, found: &Discovered, env: &SetupEnv) -> Result<Self, Box<dyn Error>> {
        let events = EVENTS.into_iter().chain(args.amend.then_some(POST_REWRITE));
        let events = events.filter(|event| !(args.no_verify && VERIFY.contains(event)));
        let events: Vec<_> = events.collect();
        let hooks = (!args.no_hooks).then(|| open_hooks(found, env, &events));
        let hooks = hooks.transpose()?;
        let index_file = &found.index_file;
        let index_file = match &hooks {
            Some(hooks) => hooks.relative(index_file),
            None => index_file,
        };
        Ok(Self {
            env: vec![("GIT_INDEX_FILE".into(), index_file.into())],
            hooks: hooks.map(Arc::new),
            no_verify: args.no_verify,
            has_editor: args.edits(),
        })
    }

    /// `determine_author_info`: tell the hooks and the editor who the author
    /// is. Git does this after it has written the index.
    fn set_author(&mut self, author: &Ident) {
        let line = author.line();
        let date = line.rsplitn(3, |&byte| byte == b' ').take(2);
        let date: Vec<_> = date.map(String::from_utf8_lossy).collect();
        for (name, value) in [
            ("GIT_AUTHOR_NAME", os_string(&author.name)),
            ("GIT_AUTHOR_EMAIL", os_string(&author.email)),
            (
                "GIT_AUTHOR_DATE",
                format!("@{} {}", date[1], date[0]).into(),
            ),
        ] {
            if let Some(hooks) = &mut self.hooks {
                Arc::make_mut(hooks).set_env(name, value.clone());
            }
            self.env.push((name.into(), value));
        }
    }

    /// Run the hooks of an event. Fails if one of them does.
    fn run(&self, event: &str, args: &[&OsStr]) -> Result<HookRun, Abort> {
        if self.no_verify && VERIFY.contains(&event) {
            return Ok(HookRun::default());
        }
        let mut input = HookInput::new(args);
        input.env.clone_from(&self.env);
        if !self.has_editor {
            // No editor will open.
            input.env.push(("GIT_EDITOR".into(), ":".into()));
        }
        let run = run_hooks(self.hooks.as_deref(), event, input);
        if run.failed {
            return Err(Abort(String::new()));
        }
        Ok(run)
    }

    /// Run a hook that can change the message.
    ///
    /// * `file`: `COMMIT_EDITMSG`.
    /// * `source`: where the message comes from.
    fn run_on_message(&self, event: &str, file: &Path, source: &[&str]) -> Result<(), Abort> {
        let file = match &self.hooks {
            Some(hooks) => hooks.relative(file),
            None => file,
        };
        let args = [file.as_os_str()].into_iter();
        let args: Vec<_> = args.chain(source.iter().map(OsStr::new)).collect();
        self.run(event, &args).map(drop)
    }
}

/// What the index contains.
struct Staged {
    tree: ObjectId,
    /// Whether there is nothing in it.
    is_empty: bool,
}

impl Staged {
    fn new(repo: &Repository, tree: ObjectId) -> Self {
        let empty = hash_object(repo.hash_algo(), ObjectType::Tree, b"");
        Self {
            tree,
            is_empty: tree == empty,
        }
    }

    /// The index as it is now.
    fn read(repo: &Repository) -> Result<Self, Box<dyn Error>> {
        let options = ReadOptions::default();
        let mut index = IndexState::read(repo.hash_algo(), repo.index_file(), &options)?;
        let tree = index.write_tree(repo, &WriteTreeOptions::default(), None);
        // As in git, this is not a fatal error.
        let tree = tree.map_err(|error| Abort(format!("error: Error building trees: {error}")))?;
        Ok(Self::new(repo, tree))
    }
}

/// `prepare_index`: refresh the index and write it as a tree.
fn write_index(repo: &Repository, hooks: &CommitHooks) -> Result<Staged, Box<dyn Error>> {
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
    if index.write_locked(repo, lock, &options)? {
        index_changed(hooks.hooks.as_deref(), false, false);
    }
    Ok(Staged::new(repo, tree))
}

/// `prepare_to_commit`, the second half of it: the message, cleaned up.
///
/// * `replaced`: the commit to amend.
/// * `author`: the author of the new commit.
fn read_message(
    args: &Args,
    found: &Discovered,
    hooks: &CommitHooks,
    replaced: Option<&Replaced>,
    author: &Ident,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let config = &found.config;
    let given = given_message(args)?;
    let edits = args.edits();
    let mode = match &args.cleanup {
        Some(mode) => mode.as_bytes(),
        None => config.string("commit.cleanup")?.unwrap_or(b"default"),
    };
    let cleanup = Cleanup::from_name(mode, edits)
        .ok_or_else(|| format!("Invalid cleanup mode {}", String::from_utf8_lossy(mode)))?;
    let comment = comment_prefix(config)?;
    let is_auto = comment.is_none();
    let comment = match comment {
        Some(comment) => comment,
        None if !edits && cleanup == Cleanup::Strip => {
            return Err("core.commentChar=auto is not supported with --cleanup=strip".into());
        }
        None => b"#",
    };

    // Where it comes from, for `prepare-commit-msg`.
    let (mut text, source) = match (given, replaced) {
        (Some(text), _) => (text, &["message"][..]),
        (None, Some(replaced)) => (replaced.message.clone(), &["commit", "HEAD"][..]),
        (None, None) => (Vec::new(), &[][..]),
    };
    if cleanup != Cleanup::Verbatim {
        text = strip_space(&text, None);
    }
    if edits {
        let mut lines = text.split(|&byte| byte == b'\n');
        if is_auto && lines.any(|line| line.starts_with(comment)) {
            return Err(
                "core.commentChar=auto is not supported if a line of the message starts \
                        with '#'"
                    .into(),
            );
        }
        text.extend(instructions(args, found, cleanup, comment, author));
    }
    let file = found.git_dir.join("COMMIT_EDITMSG");
    let failed = |error| format!("could not use '{}': {error}", file.display());
    std::fs::write(&file, &text).map_err(failed)?;
    hooks.run_on_message("prepare-commit-msg", &file, source)?;
    if edits {
        let worktree = found.worktree.as_deref().unwrap_or(&found.git_dir);
        editor::edit(&file, worktree, &hooks.env, config).map_err(|error| {
            let advice = "Please supply the message using either -m or -F option.";
            Abort(format!("error: {error}\n{advice}"))
        })?;
    }
    hooks.run_on_message("commit-msg", &file, &[])?;
    let text = std::fs::read(&file).map_err(failed)?;
    let message = cleanup.apply(&text, comment);
    if cleanup.is_empty(&message) && !args.allow_empty_message {
        return Err(Abort("Aborting commit due to empty commit message.".into()).into());
    }
    Ok(message)
}

/// Bytes for an environment variable.
fn os_string(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec());
    #[cfg(not(unix))]
    String::from_utf8_lossy(bytes).into_owned().into()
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
fn instructions(
    args: &Args,
    found: &Discovered,
    cleanup: Cleanup,
    comment: &[u8],
    author: &Ident,
) -> Vec<u8> {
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
    let date = if args.amend {
        format!("\nDate:      {}\n", date_text(author))
    } else {
        String::new()
    };
    [
        &b"\n"[..],
        &cut,
        &commented(hint.as_bytes(), comment),
        &commented(date.as_bytes(), comment),
        &commented(&branch, comment),
    ]
    .concat()
}

/// `show_ident_date`: when the author wrote the change.
fn date_text(author: &Ident) -> String {
    let (time, zone) = date_of(&author.line()).unwrap_or_default();
    show_date(time, zone, DateFormat::Normal)
}

/// `print_commit_summary`, without the statistics.
///
/// * `is_first`: whether `HEAD` had no commit before.
/// * `amends`: whether the author's date is not the current time.
fn summary(
    found: &Discovered,
    commit: &NewCommit,
    message: &[u8],
    id: &str,
    is_first: bool,
    amends: bool,
) -> Vec<u8> {
    let branch = found.branch.as_deref().unwrap_or(b"detached HEAD");
    let root = if is_first { " (root-commit)" } else { "" };
    let branch = paint(Stream::Stdout, GREEN, branch);
    let id = paint(Stream::Stdout, YELLOW, id.as_bytes());
    let mut text = [b"[", &branch[..], root.as_bytes(), b" ", &id, b"] "].concat();
    text.extend(subject(message));
    text.push(b'\n');
    if commit.author.person() != commit.committer.person() {
        text.extend([b" Author: ", &commit.author.person()[..], b"\n"].concat());
    }
    if amends {
        text.extend(format!(" Date: {}\n", date_text(commit.author)).bytes());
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
