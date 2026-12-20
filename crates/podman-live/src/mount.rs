use anyhow::Result;
use clap::{Args, Subcommand};
use nsmount::{AddOptions, MountOptions, Target};

use crate::podman::target_for_container;

#[derive(Subcommand, Debug)]
pub enum MountCommand {
    Add(MountAddArgs),
    Remount(MountRemountArgs),
    Remove(MountRemoveArgs),
    List(MountListArgs),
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
pub struct MountAddArgs {
    /// Container name or ID.
    pub container: String,
    /// Host directory to bind mount.
    pub source: std::path::PathBuf,
    /// Target directory inside the container.
    pub target: std::path::PathBuf,
    #[command(flatten)]
    flags: FlagArgs,
    /// Do not create missing target directories inside the container.
    #[arg(long)]
    no_mkdir: bool,
}

#[derive(Args, Debug)]
pub struct MountRemountArgs {
    pub container: String,
    pub target: std::path::PathBuf,
    #[command(flatten)]
    flags: FlagArgs,
}

#[derive(Args, Debug)]
pub struct MountRemoveArgs {
    pub container: String,
    pub target: std::path::PathBuf,
    /// Use regular umount2 instead of lazy MNT_DETACH (default is lazy).
    #[arg(long)]
    no_lazy: bool,
}

#[derive(Args, Debug)]
pub struct MountListArgs {
    pub container: String,
    #[arg(long, default_value = "/")]
    pub prefix: std::path::PathBuf,
}

pub fn run(cmd: MountCommand) -> Result<()> {
    match cmd {
        MountCommand::Add(args) => {
            let (_info, target) = target_for_container(&args.container)?;
            nsmount::add_mount(
                &target,
                &args.source,
                &args.target,
                AddOptions {
                    flags: args.flags.options(),
                    mkdir: !args.no_mkdir,
                },
            )?;
            println!(
                "mounted {} at {} in {}",
                args.source.display(),
                args.target.display(),
                args.container
            );
        }
        MountCommand::Remount(args) => {
            let (_info, target) = target_for_container(&args.container)?;
            nsmount::remount(&target, &args.target, args.flags.options())?;
            println!("remounted {} in {}", args.target.display(), args.container);
        }
        MountCommand::Remove(args) => {
            let (_info, target) = target_for_container(&args.container)?;
            nsmount::remove_mount(&target, &args.target, !args.no_lazy)?;
            println!("removed {} from {}", args.target.display(), args.container);
        }
        MountCommand::List(args) => {
            let (_info, target) = target_for_container(&args.container)?;
            for entry in nsmount::list_mounts(&target, &args.prefix)? {
                println!(
                    "{} {}{}{}{}",
                    entry.mount_point.display(),
                    if entry.read_only { "ro" } else { "rw" },
                    if entry.noexec { ",noexec" } else { "" },
                    if entry.nosuid { ",nosuid" } else { "" },
                    if entry.nodev { ",nodev" } else { "" },
                );
            }
        }
    }
    Ok(())
}

#[allow(dead_code)]
fn _target_pid(target: &Target) -> Option<u32> {
    match target {
        Target::Pid(pid) => Some(*pid),
        Target::MountNamespace { .. } => None,
    }
}
