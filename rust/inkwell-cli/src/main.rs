//! `ink`, the command-line tool for inkwell.

use clap::Parser;
// No command uses the library yet; this links it anyway.
use inkwell as _;

/// Command-line tool for inkwell.
#[derive(Parser)]
#[command(
    name = "ink",
    version,
    arg_required_else_help = true,
    // clap's default help leaves out the version.
    help_template = "{name} {version}\n{about-with-newline}\n{usage-heading} {usage}\n\n{all-args}"
)]
struct Cli {}

fn main() {
    Cli::parse();
}
