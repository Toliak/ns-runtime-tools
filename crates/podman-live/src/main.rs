use anyhow::Result;
use clap::{Parser, Subcommand};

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
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Mount { command } => mount::run(command),
        Command::Port { command } => ports::run(command),
    }
}
