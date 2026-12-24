//! Running hooks, from `hook.c`: programs that the user wants to run at some
//! event, such as `pre-commit`.
//!
//! [`Hooks`] knows them, from the hooks directory and the configuration.
//! `plan/hook.md` lists what differs from git.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Write, stderr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::config::{Config, ConfigEnv, ConfigError, path_from_bytes, split_key};
use crate::filter::run_blocking;
use crate::parse::maybe_bool;
use crate::setup::Discovered;

/// `hook_name_list`: the events that git has hooks for. A hook in the
/// configuration may not have such a name.
const EVENTS: [&str; 29] = [
    "applypatch-msg",
    "commit-msg",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "p4-prepare-changelist",
    "post-applypatch",
    "post-checkout",
    "post-commit",
    "post-index-change",
    "post-merge",
    "post-receive",
    "post-rewrite",
    "post-update",
    "pre-applypatch",
    "pre-auto-gc",
    "pre-commit",
    "pre-merge-commit",
    "pre-push",
    "pre-rebase",
    "pre-receive",
    "prepare-commit-msg",
    "proc-receive",
    "push-to-checkout",
    "receive-report",
    "reference-transaction",
    "sendemail-validate",
    "update",
];

/// `struct hook`: a program that git runs at some event.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Hook {
    /// An executable file in the hooks directory.
    File(PathBuf),
    /// `hook.<name>.command`, for the shell.
    Command { name: Vec<u8>, command: Vec<u8> },
}

/// The hooks of a repository, and how to run them.
#[derive(Clone, Debug)]
pub struct Hooks {
    /// Where hooks run: the top of the work tree, or the git directory.
    top: PathBuf,
    /// Where files are looked for.
    dir: PathBuf,
    /// `hook_config_cache`: those in the configuration that are not disabled,
    /// by event.
    configured: HashMap<Vec<u8>, Vec<Hook>>,
    /// `disabled_events`
    disabled: HashSet<Vec<u8>>,
    env: Vec<(OsString, Option<OsString>)>,
}

/// `struct run_hooks_opt`: what the hooks of an event get.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookInput {
    /// The arguments.
    pub args: Vec<OsString>,
    /// More environment variables.
    pub env: Vec<(OsString, OsString)>,
    /// What they can read from standard input. By default that is empty.
    pub stdin: Vec<u8>,
}

impl HookInput {
    /// Only arguments.
    ///
    /// * `args`: the arguments.
    pub fn new<S: Into<OsString>>(args: impl IntoIterator<Item = S>) -> Self {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }
}

/// What the hooks of an event did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookRun {
    /// `invoked_hook`: whether there was a hook that could be started.
    pub ran: bool,
    /// Whether one of them failed, or could not be started. At some events
    /// this stops the command.
    pub failed: bool,
    /// Why hooks could not be started.
    pub problems: Vec<String>,
}

impl Hooks {
    /// Take the hooks from the configuration of a repository.
    ///
    /// * `found`: the repository.
    /// * `env`: where the home directory is.
    ///
    /// Fails if a hook in the configuration has no command or is named like
    /// an event, even if its event never comes.
    #[maybe_async::maybe_async]
    pub async fn from_config(found: &Discovered, env: &ConfigEnv) -> Result<Self, ConfigError> {
        let top = found.worktree.as_ref().unwrap_or(&found.git_dir);
        let dir = match found.config.path("core.hookspath", env).await? {
            Some(dir) => top.join(dir),
            None => found.common_dir.join("hooks"),
        };
        let (configured, disabled) = parse_config(&found.config)?;
        // The variables of this process may hold paths from another directory.
        let is_usual = top.join(".git") == found.git_dir;
        let only_if_needed = |path: &Path| (!is_usual).then(|| path.into());
        let worktree = found.worktree.as_deref().and_then(only_if_needed);
        let prefix = found.prefix.as_deref().unwrap_or_default();
        Ok(Self {
            top: top.clone(),
            dir,
            configured,
            disabled,
            env: vec![
                ("GIT_DIR".into(), only_if_needed(&found.git_dir)),
                ("GIT_WORK_TREE".into(), worktree),
                ("GIT_PREFIX".into(), Some(path_from_bytes(prefix).into())),
            ],
        })
    }

    /// Set an environment variable for all hooks.
    ///
    /// * `name`: its name.
    /// * `value`: its value.
    pub fn set_env(&mut self, name: impl Into<OsString>, value: impl Into<OsString>) {
        self.env.push((name.into(), Some(value.into())));
    }

    /// A path as git gives it to hooks: relative to the directory they run
    /// in, if it is there.
    ///
    /// * `path`: an absolute path.
    pub fn relative<'a>(&self, path: &'a Path) -> &'a Path {
        path.strip_prefix(&self.top).unwrap_or(path)
    }

    /// `run_hooks_opt`: run the hooks of an event, one after the other, and
    /// wait for them. All of them run, even if one fails. What they print
    /// goes to standard error.
    ///
    /// * `event`: the event, such as `pre-commit`.
    /// * `input`: what they get.
    #[maybe_async::maybe_async]
    pub async fn run(&self, event: &str, input: HookInput) -> HookRun {
        if self.disabled.contains(event.as_bytes()) {
            return HookRun::default();
        }
        let hooks = self.clone();
        let event = event.to_owned();
        let run = run_blocking(move || hooks.run_all(&event, &input)).await;
        run.unwrap_or_else(|error| HookRun {
            ran: true,
            failed: true,
            problems: vec![error.to_string()],
        })
    }

    /// The file of a hook that is not run because it is not executable. Git
    /// gives a hint about it, unless `advice.ignoredHook` is `false`.
    ///
    /// * `event`: the event.
    pub fn ignored_file(&self, event: &str) -> Option<PathBuf> {
        let file = self.dir.join(event);
        let is_ignored = file.metadata().is_ok_and(|file| !is_executable(&file));
        is_ignored.then_some(file)
    }

    /// `list_hooks`, without those that are disabled.
    fn list(&self, event: &str) -> Vec<Hook> {
        let configured = self.configured.get(event.as_bytes());
        let mut hooks = configured.cloned().unwrap_or_default();
        let mut names = vec![event.to_owned()];
        // `STRIP_EXTENSION`
        names.extend(cfg!(windows).then(|| format!("{event}.exe")));
        let mut files = names.iter().map(|name| self.dir.join(name));
        let file = files.find(|file| file.metadata().is_ok_and(|file| is_executable(&file)));
        hooks.extend(file.map(Hook::File));
        hooks
    }

    fn run_all(&self, event: &str, input: &HookInput) -> HookRun {
        let mut run = HookRun::default();
        for hook in self.list(event) {
            match self.start(&hook, input) {
                Ok(mut child) => {
                    run.ran = true;
                    if let Some(mut stdin) = child.stdin.take() {
                        // It need not read everything, or anything.
                        let _ = stdin.write_all(&input.stdin);
                    }
                    run.failed |= !child.wait().is_ok_and(|status| status.success());
                }
                Err(error) => {
                    let hook = match &hook {
                        Hook::File(file) => file.display().to_string(),
                        Hook::Command { name, .. } => {
                            format!("hook.{}.command", name.escape_ascii())
                        }
                    };
                    let problem = format!("cannot run the {event} hook '{hook}': {error}");
                    run.problems.push(problem);
                    run.failed = true;
                }
            }
        }
        run
    }

    /// `pick_next_hook` and `start_command`.
    fn start(&self, hook: &Hook, input: &HookInput) -> io::Result<Child> {
        let mut command = match hook {
            Hook::File(file) if cfg!(windows) => {
                // The shell knows how to run scripts.
                shell(OsStr::new("\"$0\""), file.as_os_str())
            }
            Hook::File(file) => Command::new(self.program(file)),
            Hook::Command { command, .. } => {
                let command = path_from_bytes(command);
                shell(command.as_os_str(), command.as_os_str())
            }
        };
        match self.spawn(&mut command, input) {
            // A script that does not say what runs it. `execve` in git falls
            // back to the shell, too.
            #[cfg(unix)]
            Err(error) if error.raw_os_error() == Some(libc::ENOEXEC) => {
                let mut shell = Command::new("sh");
                shell.arg(command.get_program());
                self.spawn(&mut shell, input)
            }
            result => result,
        }
    }

    fn spawn(&self, command: &mut Command, input: &HookInput) -> io::Result<Child> {
        command.args(&input.args).current_dir(&self.top);
        for (name, value) in &self.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command.envs(input.env.iter().map(|(name, value)| (name, value)));
        command.stdin(if input.stdin.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        });
        // `stdout_to_stderr`
        command.stdout(stderr()).spawn()
    }

    /// The file as git names it, which the hook sees as `$0`. A name without
    /// a `/` would be looked for elsewhere.
    fn program(&self, file: &Path) -> PathBuf {
        let relative = self.relative(file);
        if relative.components().count() == 1 {
            Path::new(".").join(relative)
        } else {
            relative.into()
        }
    }
}

/// `prepare_shell_cmd`: a command for the shell, which can get arguments.
fn shell(script: &OsStr, name: &OsStr) -> Command {
    let mut script = script.to_owned();
    script.push(" \"$@\"");
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).arg(name);
    command
}

#[cfg(unix)]
fn is_executable(file: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&file.permissions()) & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_file: &std::fs::Metadata) -> bool {
    true
}

/// `build_hook_config_map`: the hooks in the configuration by event, and the
/// events that have no hooks at all (`hook.<event>.enabled = false`).
#[expect(clippy::type_complexity, reason = "it is only used here")]
fn parse_config(
    config: &Config,
) -> Result<(HashMap<Vec<u8>, Vec<Hook>>, HashSet<Vec<u8>>), ConfigError> {
    let mut commands = HashMap::new();
    // The names, by event, in the order in which they were last seen.
    let mut events: HashMap<&[u8], Vec<&[u8]>> = HashMap::new();
    let mut disabled = HashSet::new();
    // Names of hooks, not of events.
    let mut names = HashSet::new();
    for (key, value) in config.entries() {
        let Some((section, Some(name), field)) = split_key(key) else {
            continue;
        };
        if section != b"hook" {
            continue;
        }
        let bad = |reason| ConfigError {
            key: key.clone(),
            reason,
        };
        let text = || value.as_deref().ok_or_else(|| bad("missing value"));
        match &field[..] {
            b"event" => {
                let event = text()?;
                if event.is_empty() {
                    let lists = events.values_mut();
                    lists.for_each(|names| names.retain(|other| *other != name));
                    continue;
                }
                if EVENTS.iter().any(|event| event.as_bytes() == name) {
                    return Err(bad("a hook may not have the name of an event"));
                }
                let names = events.entry(event).or_default();
                names.retain(|other| *other != name);
                names.push(name);
            }
            b"command" => {
                commands.insert(name, text()?);
                names.insert(name);
            }
            b"enabled" => match maybe_bool(value.as_deref()) {
                Some(true) => {
                    disabled.remove(name);
                }
                Some(false) => {
                    disabled.insert(name);
                }
                None => {}
            },
            b"parallel" if maybe_bool(value.as_deref()).is_some() => {
                names.insert(name);
            }
            _ => {}
        }
    }

    let mut configured = HashMap::new();
    for (event, hooks) in &events {
        names.extend(hooks);
        let mut found = Vec::new();
        for name in hooks.iter().filter(|name| !disabled.contains(**name)) {
            let command = commands.get(name).ok_or_else(|| ConfigError {
                key: [b"hook.", *name, b".command"].concat(),
                reason: "it must be set, or the event of the hook removed",
            })?;
            found.push(Hook::Command {
                name: name.to_vec(),
                command: command.to_vec(),
            });
        }
        configured.insert(event.to_vec(), found);
    }
    let disabled = disabled.difference(&names);
    Ok((configured, disabled.map(|name| name.to_vec()).collect()))
}

#[cfg(test)]
mod tests {
    use super::{Hook, parse_config};
    use crate::config::Config;

    fn config(entries: &[(&str, Option<&str>)]) -> Config {
        let entries = entries.iter().map(|(key, value)| {
            let value = value.map(|value| value.as_bytes().to_vec());
            (key.as_bytes().to_vec(), value)
        });
        Config::new(entries.collect())
    }

    #[test]
    fn hooks_are_found_in_the_configuration() {
        let entries = [
            ("hook.a.command", Some("old")),
            ("hook.a.event", Some("pre-commit")),
            ("hook.b.event", Some("pre-commit")),
            ("hook.b.command", Some("b")),
            ("hook.a.event", Some("post-commit")),
            // This puts it last.
            ("hook.a.event", Some("pre-commit")),
            ("hook.a.command", Some("a")),
            ("hook.off.event", Some("pre-commit")),
            ("hook.off.enabled", Some("false")),
            ("hook.reset.event", Some("pre-commit")),
            ("hook.reset.event", Some("")),
            ("hook.on.enabled", Some("no")),
            ("hook.on.enabled", None),
            ("hook.post-commit.enabled", Some("off")),
            ("hook.jobs", Some("3")),
        ];
        let (hooks, disabled) = parse_config(&config(&entries)).unwrap();
        let commands = |event: &[u8]| -> Vec<_> {
            let hooks = hooks[event].iter().map(|hook| match hook {
                Hook::Command { command, .. } => String::from_utf8_lossy(command),
                Hook::File(_) => unreachable!(),
            });
            hooks.collect()
        };
        assert_eq!(commands(b"pre-commit"), ["b", "a"]);
        assert_eq!(commands(b"post-commit"), ["a"]);
        assert_eq!(disabled, [b"post-commit".to_vec()].into());
    }

    #[test]
    fn bad_hooks_are_refused() {
        for (key, value) in [
            ("hook.a.event", Some("pre-commit")),
            ("hook.a.event", None),
            ("hook.a.command", None),
            ("hook.update.event", Some("pre-commit")),
        ] {
            assert!(parse_config(&config(&[(key, value)])).is_err(), "{key}");
        }
    }
}
