//! `ink`, the command-line tool for inkwell.

mod commit;
mod common;
mod editor;
mod stage;
mod switch;
mod unstage;

use std::error::Error;
use std::fmt;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// What a command gives back: its exit status, or why it failed.
type Outcome = Result<ExitCode, Box<dyn Error>>;

/// Why a command stopped without anything being wrong with the repository.
/// Git then exits with status 1. It is empty if a hook stopped it, which should
/// have said why.
#[derive(Debug)]
struct Abort(String);

impl fmt::Display for Abort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Abort {}

/// Command-line tool for inkwell.
#[derive(Parser)]
#[command(
    name = "ink",
    version,
    arg_required_else_help = true,
    // clap's default help leaves out the version.
    help_template = "{name} {version}\n{about-with-newline}\n{usage-heading} {usage}\n\n{all-args}"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Stage(stage::Args),
    Unstage(unstage::Args),
    Commit(commit::Args),
    Switch(switch::Args),
}

fn main() -> ExitCode {
    let outcome = match Cli::parse().command {
        Command::Stage(args) => stage::run(&args),
        Command::Unstage(args) => unstage::run(&args),
        Command::Commit(args) => commit::run(&args),
        Command::Switch(args) => switch::run(&args),
    };
    outcome.unwrap_or_else(|error| {
        if error.is::<Abort>() {
            let reason = error.to_string();
            if !reason.is_empty() {
                eprintln!("{reason}");
            }
            return ExitCode::FAILURE;
        }
        eprintln!("fatal: {error}");
        ExitCode::from(128)
    })
}
