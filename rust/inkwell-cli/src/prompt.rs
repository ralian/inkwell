//! Letting the user choose from a list, with `demand`. `plan/terminal.md` says
//! what it needs from us.

use std::error::Error;
use std::io::{self, ErrorKind, IsTerminal, stderr, stdin};

use console::Term;
use demand::{DemandOption, MultiSelect, Select, Theme};
use inkwell::checkout::LocalChange;
use inkwell::config::Config;

use crate::Abort;
use crate::color::{self, Stream};

type Fallible<T> = Result<T, Box<dyn Error>>;

/// Whether somebody can see a list and answer.
pub fn has_terminal() -> bool {
    stdin().is_terminal() && stderr().is_terminal()
}

/// Fail if nobody could see a list or answer. `demand` would wait forever, or
/// fail with a message that does not help.
pub fn check_terminal() -> Fallible<()> {
    if has_terminal() {
        Ok(())
    } else {
        Err("--interactive needs a terminal".into())
    }
}

/// Let the user choose one of several things.
///
/// * `title`: what is shown above the list.
/// * `options`: how each thing is shown, and the thing itself.
pub fn pick_one<T>(title: &str, options: Vec<(String, T)>) -> Fallible<T> {
    let theme = theme();
    let list = Select::new(title)
        .filterable(true)
        .theme(&theme)
        .options(labeled(options));
    ask(|| list.run())
}

/// Let the user choose any number of files. Returns their paths, or nothing if
/// there are no files.
///
/// * `title`: what is shown above the list.
/// * `files`: the files, and how they changed.
/// * `config`: the repository's configuration.
pub fn pick_files(title: &str, files: Vec<LocalChange>, config: &Config) -> Fallible<Vec<Vec<u8>>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let quote = config.bool("core.quotepath")?.unwrap_or(true);
    let options = files.into_iter().map(|file| {
        let line = String::from_utf8_lossy(&file.line(quote)).replacen('\t', " ", 1);
        (line, file.path)
    });
    let theme = theme();
    let list = MultiSelect::new(title)
        .filterable(true)
        .theme(&theme)
        .options(labeled(options.collect()));
    ask(|| list.run())
}

fn labeled<T>(options: Vec<(String, T)>) -> Vec<DemandOption<T>> {
    let options = options.into_iter();
    options
        .map(|(label, item)| DemandOption::with_label(printable(&label), item))
        .collect()
}

/// Text without characters that could control the terminal.
fn printable(text: &str) -> String {
    let chars = text.chars().map(|c| match c.is_control() {
        true => c.escape_default().to_string(),
        false => c.to_string(),
    });
    chars.collect()
}

/// The colors of the terminal, or none.
fn theme() -> Theme {
    let is_colored = color::is_enabled(Stream::Stderr);
    console::set_colors_enabled_stderr(is_colored);
    let plain = Theme::new();
    if !is_colored {
        return plain;
    }
    // The greys that `demand` has for these cannot be read on black.
    let mut theme = Theme::base16();
    theme.help_key = plain.help_key;
    theme.help_desc = plain.help_desc;
    theme.help_sep = plain.help_sep;
    theme
}

/// Show a list and clean up after it.
fn ask<T>(run: impl FnOnce() -> io::Result<T>) -> Fallible<T> {
    let _handler = InterruptHandler::keep();
    run().map_err(|error| {
        // It stays hidden if reading fails.
        let _ = Term::stderr().show_cursor();
        match error.kind() {
            ErrorKind::Interrupted => Abort("Cancelled".into()).into(),
            _ => error.into(),
        }
    })
}

/// Puts back what the interrupt key does when dropped. `demand` leaves a handler
/// behind that ignores it.
struct InterruptHandler {
    #[cfg(unix)]
    old: libc::sighandler_t,
}

impl InterruptHandler {
    fn keep() -> Self {
        Self {
            // SAFETY: the default action runs no code of ours.
            #[cfg(unix)]
            old: unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) },
        }
    }
}

impl Drop for InterruptHandler {
    fn drop(&mut self) {
        // SAFETY: this was the handler before.
        #[cfg(unix)]
        unsafe {
            libc::signal(libc::SIGINT, self.old)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn labels_cannot_control_the_terminal() {
        assert_eq!(printable("a\x1b[2J\u{9b}é"), "a\\u{1b}[2J\\u{9b}é");
    }
}
