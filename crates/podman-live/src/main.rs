use std::io;

use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{Shell, generate};

mod mount;
mod podman;
mod ports;

#[derive(Parser, Debug)]
#[command(name = "podman-live", version, about = "Live mounts and ports for rootless Podman containers")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Manage live bind mounts in a running container.
    Mount {
        #[command(subcommand)]
        command: mount::MountCommand,
    },
    /// Manage live port forwarding in a running container.
    Port {
        #[command(subcommand)]
        command: ports::PortCommand,
    },
    /// Generate shell completion scripts.
    Completion(CompletionArgs),
}

#[derive(Args, Debug)]
struct CompletionArgs {
    /// Shell to generate completions for.
    #[arg(value_enum)]
    shell: CompletionShell,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CompletionShell {
    Zsh,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Mount { command } => mount::run(command),
        Command::Port { command } => ports::run(command),
        Command::Completion(args) => {
            let mut command = Cli::command();
            let shell = match args.shell {
                CompletionShell::Zsh => Shell::Zsh,
            };
            generate(shell, &mut command, "podman-live", &mut io::stdout().lock());
            Ok(())
        }
    }
}
