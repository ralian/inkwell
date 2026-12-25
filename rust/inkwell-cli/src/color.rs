//! Whether to print in color, and in which. `plan/terminal.md` has the rules.

use std::io::{IsTerminal, stderr, stdout};
use std::sync::OnceLock;

use anstyle::{AnsiColor, Style};
use inkwell::config::{Config, ConfigError};

/// When to use color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum When {
    /// If the environment, `color.ui` and the terminal allow it
    #[default]
    Auto,
    /// Even if the output is not a terminal
    Always,
    /// Not at all
    Never,
}

/// Where text is printed.
#[derive(Clone, Copy, Debug)]
pub enum Stream {
    Stdout,
    Stderr,
}

const BOLD_RED: Style = AnsiColor::Red.on_default().bold();
const BOLD_YELLOW: Style = AnsiColor::Yellow.on_default().bold();
pub const RED: Style = AnsiColor::Red.on_default();
pub const GREEN: Style = AnsiColor::Green.on_default();
pub const YELLOW: Style = AnsiColor::Yellow.on_default();

/// `--color`
static OPTION: OnceLock<When> = OnceLock::new();
/// `color.ui`
static SETTING: OnceLock<When> = OnceLock::new();

/// Keep what `--color` says.
pub fn set_option(when: When) {
    OPTION.get_or_init(|| when);
}

/// Keep what `color.ui` says. Before this, it counts as not set.
pub fn set_config(config: &Config) -> Result<(), ConfigError> {
    let when = from_config(config)?;
    SETTING.get_or_init(|| when);
    Ok(())
}

/// `git_config_colorbool`
fn from_config(config: &Config) -> Result<When, ConfigError> {
    let value = config.value("color.ui").flatten().unwrap_or_default();
    let named = [
        ("never", When::Never),
        ("always", When::Always),
        ("auto", When::Auto),
    ];
    let named = named
        .into_iter()
        .find(|(name, _)| value.eq_ignore_ascii_case(name.as_bytes()));
    if let Some((_, when)) = named {
        return Ok(when);
    }
    Ok(match config.bool("color.ui")? {
        Some(false) => When::Never,
        _ => When::Auto,
    })
}

/// What the environment variables say.
fn from_env() -> When {
    if anstyle_query::no_color() {
        When::Never
    } else if anstyle_query::clicolor_force() {
        When::Always
    } else if anstyle_query::clicolor() == Some(false) {
        When::Never
    } else {
        When::Auto
    }
}

/// The first that is not [`When::Auto`] decides, or else the terminal.
fn decide(choices: [When; 3], terminal: impl FnOnce() -> bool) -> bool {
    match choices.into_iter().find(|&when| when != When::Auto) {
        Some(when) => when == When::Always,
        None => terminal(),
    }
}

/// Whether to print in color.
pub fn is_enabled(stream: Stream) -> bool {
    let kept = |kept: &OnceLock<When>| kept.get().copied().unwrap_or_default();
    decide([kept(&OPTION), from_env(), kept(&SETTING)], || {
        let is_terminal = match stream {
            Stream::Stdout => stdout().is_terminal(),
            Stream::Stderr => stderr().is_terminal(),
        };
        is_terminal && anstyle_query::term_supports_ansi_color()
    })
}

/// Text in a style, if there is color. The bytes of the text stay as they are.
pub fn paint(stream: Stream, style: Style, text: &[u8]) -> Vec<u8> {
    if !is_enabled(stream) {
        return text.to_vec();
    }
    let (start, end) = (style.render(), style.render_reset());
    [
        start.to_string().as_bytes(),
        text,
        end.to_string().as_bytes(),
    ]
    .concat()
}

/// A message for standard error, with color where a line says what it is.
pub fn message(text: &str) -> String {
    if is_enabled(Stream::Stderr) {
        text.split_inclusive('\n').map(color_line).collect()
    } else {
        text.to_owned()
    }
}

fn color_line(line: &str) -> String {
    let styles = [
        ("fatal:", BOLD_RED),
        ("error:", BOLD_RED),
        ("warning:", BOLD_YELLOW),
        ("Warning:", BOLD_YELLOW),
        ("hint:", YELLOW),
    ];
    let found = styles.iter().find(|(prefix, _)| line.starts_with(prefix));
    let Some(&(prefix, style)) = found else {
        return line.to_owned();
    };
    let len = match prefix {
        "hint:" => line.trim_end_matches('\n').len(),
        _ => prefix.len(),
    };
    let (colored, rest) = line.split_at(len);
    format!("{style}{colored}{style:#}{rest}")
}

/// Print a message to standard error, like `eprintln!`, but with the colors of
/// [`message`].
macro_rules! report {
    ($($text:tt)*) => {
        eprintln!("{}", $crate::color::message(&format!($($text)*)))
    };
}
pub(crate) use report;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_choice_decides() {
        use When::{Always, Auto, Never};
        for (choices, terminal, expected) in [
            ([Auto, Auto, Auto], true, true),
            ([Auto, Auto, Auto], false, false),
            ([Always, Never, Never], false, true),
            ([Never, Always, Always], true, false),
            ([Auto, Never, Always], true, false),
            ([Auto, Always, Never], false, true),
            ([Auto, Auto, Always], false, true),
            ([Auto, Auto, Never], true, false),
        ] {
            assert_eq!(decide(choices, || terminal), expected, "{choices:?}");
        }
    }

    #[test]
    fn color_ui_is_read_like_in_git() {
        for (value, expected) in [
            (Some("ALWAYS"), Some(When::Always)),
            (Some("never"), Some(When::Never)),
            (Some("Auto"), Some(When::Auto)),
            (Some("false"), Some(When::Never)),
            (Some("0"), Some(When::Never)),
            (Some(""), Some(When::Never)),
            (Some("true"), Some(When::Auto)),
            (None, Some(When::Auto)),
            (Some("sometimes"), None),
        ] {
            let entry = (b"color.ui".to_vec(), value.map(Into::into));
            let config = Config::new(vec![entry]);
            assert_eq!(from_config(&config).ok(), expected, "{value:?}");
        }
        assert_eq!(from_config(&Config::new(vec![])).ok(), Some(When::Auto));
    }

    #[test]
    fn only_the_start_of_a_line_is_colored() {
        assert_eq!(
            color_line("error: an error: b\n"),
            "\x1b[1m\x1b[31merror:\x1b[0m an error: b\n"
        );
        assert_eq!(color_line("hint: do it\n"), "\x1b[33mhint: do it\x1b[0m\n");
        assert_eq!(color_line("\terror: a file\n"), "\terror: a file\n");
    }
}
