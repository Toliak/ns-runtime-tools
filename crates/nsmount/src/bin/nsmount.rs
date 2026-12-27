use std::io;
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum, ValueHint};
use clap_complete::{Shell, generate};
use nsmount::{AddOptions, MountOptions, Target};

#[derive(Parser, Debug)]
#[command(name = "nsmount", version, about = "Mount host directories into live rootless namespaces")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Add(AddArgs),
    Remount(RemountArgs),
    Remove(RemoveArgs),
    List(ListArgs),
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

#[derive(Args, Debug)]
struct TargetArgs {
    /// Target process PID; its user and mount namespaces are used.
    #[arg(long)]
    pid: Option<u32>,
    /// Target mount namespace path (e.g. /proc/<pid>/ns/mnt).
    #[arg(long, value_hint = ValueHint::FilePath)]
    mnt_ns: Option<PathBuf>,
    /// User namespace path that owns the target mount namespace (optional with --mnt-ns).
    #[arg(long, value_hint = ValueHint::FilePath)]
    user_ns: Option<PathBuf>,
}

impl TargetArgs {
    fn into_target(self) -> Result<Target> {
        match (self.pid, self.mnt_ns, self.user_ns) {
            (Some(pid), None, None) => Ok(Target::Pid(pid)),
            (None, Some(mnt_ns), user_ns) => Ok(Target::MountNamespace { mnt_ns, user_ns }),
            (Some(_), Some(_), _) => bail!("use either --pid or --mnt-ns, not both"),
            (None, None, Some(_)) => bail!("--user-ns requires --mnt-ns"),
            (None, None, None) => bail!("one of --pid or --mnt-ns is required"),
            (Some(_), None, Some(_)) => bail!("--user-ns requires --mnt-ns"),
        }
    }
}

#[derive(Args, Debug, Default)]
struct FlagArgs {
    #[arg(long, conflicts_with = "rw")]
    ro: bool,
    #[arg(long)]
    rw: bool,
    #[arg(long, conflicts_with = "exec")]
    noexec: bool,
    #[arg(long)]
    exec: bool,
    #[arg(long, conflicts_with = "suid")]
    nosuid: bool,
    #[arg(long)]
    suid: bool,
    #[arg(long, conflicts_with = "dev")]
    nodev: bool,
    #[arg(long)]
    dev: bool,
    /// Apply the mount recursively (AT_RECURSIVE).
    #[arg(long)]
    recursive: bool,
}

impl FlagArgs {
    fn options(&self) -> MountOptions {
        MountOptions {
            read_only: if self.ro {
                Some(true)
            } else if self.rw {
                Some(false)
            } else {
                None
            },
            noexec: if self.noexec {
                Some(true)
            } else if self.exec {
                Some(false)
            } else {
                None
            },
            nosuid: if self.nosuid {
                Some(true)
            } else if self.suid {
                Some(false)
            } else {
                None
            },
            nodev: if self.nodev {
                Some(true)
            } else if self.dev {
                Some(false)
            } else {
                None
            },
            recursive: self.recursive,
        }
    }
}

#[derive(Args, Debug)]
struct AddArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Host directory to bind mount.
    #[arg(value_hint = ValueHint::DirPath)]
    source: PathBuf,
    /// Target directory inside the target mount namespace.
    #[arg(value_hint = ValueHint::Other)]
    target_path: PathBuf,
    #[command(flatten)]
    flags: FlagArgs,
    /// Do not create missing target directories inside the namespace.
    #[arg(long)]
    no_mkdir: bool,
}

#[derive(Args, Debug)]
struct RemountArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Mount point inside the target mount namespace.
    #[arg(value_hint = ValueHint::Other)]
    target_path: PathBuf,
    #[command(flatten)]
    flags: FlagArgs,
}

#[derive(Args, Debug)]
struct RemoveArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Mount point inside the target mount namespace.
    #[arg(value_hint = ValueHint::Other)]
    target_path: PathBuf,
    /// Use regular umount2 instead of lazy MNT_DETACH (default is lazy).
    #[arg(long)]
    no_lazy: bool,
}

#[derive(Args, Debug)]
struct ListArgs {
    #[command(flatten)]
    target: TargetArgs,
    /// Only show mount points at or below this absolute path.
    #[arg(long, default_value = "/", value_hint = ValueHint::Other)]
    prefix: PathBuf,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Add(args) => {
            let target = args.target.into_target()?;
            nsmount::add_mount(
                &target,
                &args.source,
                &args.target_path,
                AddOptions {
                    flags: args.flags.options(),
                    mkdir: !args.no_mkdir,
                },
            )?;
            println!(
                "mounted {} at {}",
                args.source.display(),
                args.target_path.display()
            );
        }
        Command::Remount(args) => {
            let target = args.target.into_target()?;
            nsmount::remount(&target, &args.target_path, args.flags.options())?;
            println!("remounted {}", args.target_path.display());
        }
        Command::Remove(args) => {
            let target = args.target.into_target()?;
            nsmount::remove_mount(&target, &args.target_path, !args.no_lazy)?;
            println!("removed {}", args.target_path.display());
        }
        Command::List(args) => {
            let target = args.target.into_target()?;
            for entry in nsmount::list_mounts(&target, &args.prefix)? {
                println!("{entry}");
            }
        }
        Command::Completion(args) => {
            let mut command = Cli::command();
            let shell = match args.shell {
                CompletionShell::Zsh => Shell::Zsh,
            };
            generate(shell, &mut command, "nsmount", &mut io::stdout().lock());
        }
    }
    Ok(())
}
