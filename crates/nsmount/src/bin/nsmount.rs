use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum, ValueHint};
use clap_complete::{Shell, generate};
use nsmount::{AddOptions, MountOptions, Target};

const COMPLETE_ENV: &str = "_NSMOUNT_COMPLETE";
const ZSH_COMPLETION_HELPERS: &str = r#"
_nsmount_pids() {
    local cmd=${_nsmount_command:-${commands[nsmount]:-nsmount}}
    local -a pids
    pids=("${(@f)$(_NSMOUNT_COMPLETE=pid "$cmd" 2>/dev/null)}")
    if (( ${#pids} )); then
        _describe -V 'processes' pids
    else
        return 1
    fi
}

_nsmount_mounts() {
    local cmd=${_nsmount_command:-${commands[nsmount]:-nsmount}}
    local -a target_args mounts
    local i word
    for (( i = 2; i < CURRENT; i++ )); do
        word=$words[i]
        case $word in
            --pid|--mnt-ns|--user-ns)
                if (( i + 1 < CURRENT )); then
                    target_args+=("$word" "$words[i+1]")
                    i=$((i + 1))
                fi
                ;;
            --pid=*|--mnt-ns=*|--user-ns=*)
                target_args+=("$word")
                ;;
        esac
    done
    if (( ${#target_args} == 0 )); then
        return 1
    fi
    mounts=("${(@f)$(_NSMOUNT_COMPLETE=mounts "$cmd" "${target_args[@]}" 2>/dev/null)}")
    if (( ${#mounts} )); then
        _describe -V 'mount points' mounts
    else
        return 1
    fi
}
"#;

#[derive(Parser, Debug)]
#[command(name = "nsmount", version, about = "Mount host directories into live rootless namespaces")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Add a bind mount to a running namespace.
    Add(AddArgs),
    /// Change mount flags on an existing bind mount.
    Remount(RemountArgs),
    /// Remove a live bind mount.
    Remove(RemoveArgs),
    /// List live mounts in a namespace.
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

#[derive(Parser, Debug)]
struct CompletionTarget {
    #[command(flatten)]
    target: TargetArgs,
}

fn zsh_completion_script() -> String {
    let mut command = Cli::command();
    let mut bytes = Vec::new();
    generate(Shell::Zsh, &mut command, "nsmount", &mut bytes);
    let mut script = String::from_utf8(bytes).expect("zsh completion script is UTF-8");

    let header = "#compdef nsmount\n";
    assert!(script.starts_with(header), "unexpected zsh completion header");
    script.insert_str(header.len(), ZSH_COMPLETION_HELPERS);

    fn replace(script: &mut String, old: &str, new: &str, expected: usize) {
        let count = script.matches(old).count();
        assert_eq!(
            count, expected,
            "unexpected zsh completion layout for {old:?}"
        );
        *script = script.replace(old, new);
    }

    replace(
        &mut script,
        "\n_nsmount() {\n",
        "\n_nsmount() {\n    typeset -g _nsmount_command=\"${words[1]}\"\n",
        1,
    );
    replace(&mut script, ":PID:_default", ":PID:_nsmount_pids", 4);
    replace(
        &mut script,
        ":target_path -- Mount point inside the target mount namespace:",
        ":target_path -- Mount point inside the target mount namespace:_nsmount_mounts",
        2,
    );
    replace(&mut script, ":PREFIX:", ":PREFIX:_nsmount_mounts", 1);
    script
}

fn sanitize_completion_description(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch == ':' || ch.is_control() { '_' } else { ch })
        .collect()
}

fn print_completion_pids() {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
            continue;
        };
        let comm = sanitize_completion_description(comm.trim());
        pids.push((pid, comm));
    }
    pids.sort_by_key(|(pid, _)| *pid);
    for (pid, comm) in pids {
        println!("{pid}:{comm}");
    }
}

fn print_completion_mounts(args: impl Iterator<Item = OsString>) {
    let parsed = CompletionTarget::try_parse_from(
        std::iter::once(OsString::from("nsmount")).chain(args),
    );
    let Ok(parsed) = parsed else {
        return;
    };
    let Ok(target) = parsed.target.into_target() else {
        return;
    };
    let Ok(entries) = nsmount::list_mounts(&target, Path::new("/")) else {
        return;
    };
    let mut points: Vec<PathBuf> = entries.into_iter().map(|entry| entry.mount_point).collect();
    points.dedup();
    for point in points {
        println!("{}", point.display());
    }
}

fn run_completion_helper(mode: &str) {
    match mode {
        "pid" => print_completion_pids(),
        "mounts" => print_completion_mounts(std::env::args_os().skip(1)),
        _ => {}
    }
}

fn main() -> Result<()> {
    if let Ok(mode) = std::env::var(COMPLETE_ENV) {
        run_completion_helper(&mode);
        return Ok(());
    }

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
            match args.shell {
                CompletionShell::Zsh => {
                    let script = zsh_completion_script();
                    io::stdout().lock().write_all(script.as_bytes())?;
                }
            }
        }
    }
    Ok(())
}
