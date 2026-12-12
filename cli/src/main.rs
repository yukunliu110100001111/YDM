//! `ydm` command line tool. Phase 0: skeleton only.

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "ydm", version, about = "YDM download manager (CLI)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print CLI and engine versions.
    Info,
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
        Command::Info => {
            println!("ydm-cli {}", env!("CARGO_PKG_VERSION"));
            println!("{}", engine::version_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_info() {
        let cli = Cli::try_parse_from(["ydm", "info"]).unwrap();
        assert!(matches!(cli.command, Command::Info));
    }
}
