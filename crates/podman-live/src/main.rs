use std::io::{self, Write};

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
    /// Print running container names and IDs for shell completion.
    #[command(name = "__complete-containers", hide = true)]
    CompleteContainers,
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

const CONTAINER_COMPLETION_SPEC: &str = ":container -- Container name or ID:";
const ZSH_CONTAINER_HELPER: &str = r#"
_podman_live_containers() {
    local cmd=${words[1]}
    local -a containers
    containers=("${(@f)$("$cmd" __complete-containers 2>/dev/null)}")
    if (( ${#containers} )); then
        _describe -V 'containers' containers
    else
        return 1
    fi
}
"#;

fn zsh_completion_script() -> String {
    let mut command = Cli::command();
    let mut bytes = Vec::new();
    generate(Shell::Zsh, &mut command, "podman-live", &mut bytes);
    let mut script = String::from_utf8(bytes).expect("zsh completion script is UTF-8");

    let header = "#compdef podman-live\n";
    assert!(script.starts_with(header), "unexpected zsh completion header");
    script.insert_str(header.len(), ZSH_CONTAINER_HELPER);

    let count = script.matches(CONTAINER_COMPLETION_SPEC).count();
    assert_eq!(
        count, 7,
        "unexpected zsh completion layout for container arguments"
    );
    let action = format!("{CONTAINER_COMPLETION_SPEC}_podman_live_containers");
    script = script.replace(CONTAINER_COMPLETION_SPEC, &action);
    script
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Mount { command } => mount::run(command),
        Command::Port { command } => ports::run(command),
        Command::Completion(args) => {
            match args.shell {
                CompletionShell::Zsh => {
                    let script = zsh_completion_script();
                    io::stdout().lock().write_all(script.as_bytes())?;
                }
            }
            Ok(())
        }
        Command::CompleteContainers => {
            for candidate in podman::completion_candidates() {
                println!("{candidate}");
            }
            Ok(())
        }
    }
}
