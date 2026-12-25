//! Letting the user edit a file, from `editor.c`.

use std::env::var_os;
use std::error::Error;
use std::ffi::OsString;
use std::io::{IsTerminal, stderr};
use std::path::Path;
use std::process::{Command, ExitStatus};

use inkwell::config::Config;

use crate::color::message;

/// `launch_editor`: open a file in the user's editor and wait until it is
/// closed.
///
/// * `file`: the file.
/// * `worktree`: the directory to run the editor in.
/// * `env`: more environment variables.
/// * `config`: the repository's configuration.
pub fn edit(
    file: &Path,
    worktree: &Path,
    env: &[(OsString, OsString)],
    config: &Config,
) -> Result<(), Box<dyn Error>> {
    let terminal_is_dumb = var_os("TERM").is_none_or(|terminal| terminal == "dumb");
    let editor = editor(config, terminal_is_dumb)?;
    if editor == ":" {
        return Ok(());
    }
    let show_hint =
        config.bool("advice.waitingforeditor")?.unwrap_or(true) && stderr().is_terminal();
    if show_hint {
        let end = if terminal_is_dumb { '\n' } else { ' ' };
        let hint = message("hint: Waiting for your editor to close the file...");
        eprint!("{hint}{end}");
    }
    let mut command = shell(&editor);
    command.arg(file).current_dir(worktree);
    command.envs(env.iter().map(|(name, value)| (name, value)));
    let status = wait(&mut command);
    if show_hint && !terminal_is_dumb {
        eprint!("\r\x1b[K");
    }
    let editor = editor.display();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(format!("there was a problem with the editor '{editor}'").into()),
        Err(error) => Err(format!("unable to start editor '{editor}': {error}").into()),
    }
}

/// `git_editor`.
fn editor(config: &Config, terminal_is_dumb: bool) -> Result<OsString, Box<dyn Error>> {
    if let Some(editor) = var_os("GIT_EDITOR") {
        return Ok(editor);
    }
    if let Some(editor) = config.string("core.editor")? {
        return Ok(String::from_utf8(editor.to_vec())?.into());
    }
    let visual = var_os("VISUAL").filter(|_| !terminal_is_dumb);
    let default = (!terminal_is_dumb).then(|| "vi".into());
    let editor = visual.or_else(|| var_os("EDITOR")).or(default);
    editor.ok_or_else(|| "Terminal is dumb, but EDITOR unset".into())
}

/// The editor may be a command with arguments. More can be added.
fn shell(editor: &OsString) -> Command {
    let mut script = editor.clone();
    script.push(" \"$@\"");
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).arg(editor);
    command
}

/// Run a program, which alone decides what the interrupt key does.
#[cfg(unix)]
fn wait(command: &mut Command) -> std::io::Result<ExitStatus> {
    let mut child = command.spawn()?;
    let signals = [libc::SIGINT, libc::SIGQUIT];
    // SAFETY: ignoring a signal runs no code, and the old handlers are put back.
    let old = signals.map(|signal| unsafe { libc::signal(signal, libc::SIG_IGN) });
    let status = child.wait();
    for (signal, handler) in signals.into_iter().zip(old) {
        // SAFETY: as above.
        unsafe { libc::signal(signal, handler) };
    }
    status
}

#[cfg(not(unix))]
fn wait(command: &mut Command) -> std::io::Result<ExitStatus> {
    command.status()
}
