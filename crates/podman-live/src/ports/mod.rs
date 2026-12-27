mod pesto;
mod sidecar;

use std::net::{IpAddr, TcpListener, UdpSocket};
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueHint};
use pesto::Proto;

use crate::podman;
use sidecar::{ensure_sidecar, existing_sidecar};

#[derive(Subcommand, Debug)]
pub enum PortCommand {
    /// Forward a new host TCP/UDP port to a port inside the container.
    Add(PortAddArgs),
    /// Remove a live host port forwarding rule.
    Remove(PortRemoveArgs),
    /// List live port forwarding rules.
    List(PortListArgs),
}

#[derive(Args, Debug)]
pub struct PortAddArgs {
    /// Container name or ID.
    #[arg(value_hint = ValueHint::Other)]
    pub container: String,
    /// Host port to listen on.
    pub host_port: u16,
    /// Container port to forward to.
    pub container_port: u16,
    /// Host address to bind (default: 127.0.0.1).
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: IpAddr,
    /// Protocol: tcp or udp.
    #[arg(long, value_enum, default_value_t = Proto::Tcp)]
    pub proto: Proto,
}

#[derive(Args, Debug)]
pub struct PortRemoveArgs {
    /// Container name or ID.
    #[arg(value_hint = ValueHint::Other)]
    pub container: String,
    /// Host port to remove.
    pub host_port: u16,
    /// Bound host address (default: 127.0.0.1).
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: IpAddr,
    /// Protocol: tcp or udp.
    #[arg(long, value_enum, default_value_t = Proto::Tcp)]
    pub proto: Proto,
}

#[derive(Args, Debug)]
pub struct PortListArgs {
    /// Container name or ID.
    #[arg(value_hint = ValueHint::Other)]
    pub container: String,
}

fn check_host_port_free(proto: Proto, bind: IpAddr, port: u16) -> Result<()> {
    let result = match proto {
        Proto::Tcp => TcpListener::bind((bind, port)).map(|_| ()),
        Proto::Udp => UdpSocket::bind((bind, port)).map(|_| ()),
    };
    result.with_context(|| {
        format!(
            "host {} address {}:{} is not available",
            proto.as_str(),
            bind,
            port
        )
    })
}

fn check_host_port(port: u16) -> Result<()> {
    if port == 0 {
        bail!("host port must be between 1 and 65535");
    }
    let start = std::fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(1024);
    if port < start && unsafe { libc::geteuid() } != 0 {
        bail!(
            "host port {port} is privileged: rootless processes can bind ports >= {start} \
             (ip_unprivileged_port_start={start})"
        );
    }
    Ok(())
}

pub fn run(cmd: PortCommand) -> Result<()> {
    match cmd {
        PortCommand::Add(args) => {
            if args.container_port == 0 {
                bail!("container port must be between 1 and 65535");
            }
            check_host_port(args.host_port)?;
            let info = podman::inspect_container(&args.container)?;
            check_host_port_free(args.proto, args.bind, args.host_port)?;
            let sidecar = ensure_sidecar(&info)?;
            pesto::add_rule(
                &sidecar.socket,
                args.proto,
                args.bind,
                args.host_port,
                args.container_port,
            )
            .with_context(|| {
                format!(
                    "add {} forwarding {}:{} -> {}:{} in {}",
                    args.proto.as_str(),
                    args.bind,
                    args.host_port,
                    args.container_port,
                    args.proto.as_str(),
                    args.container
                )
            })?;
            println!(
                "forwarding {} {}:{} -> container:{} in {}",
                args.proto.as_str(),
                args.bind,
                args.host_port,
                args.container_port,
                args.container
            );
        }
        PortCommand::Remove(args) => {
            let info = podman::inspect_container(&args.container)?;
            let sidecar = existing_sidecar(&info)?
                .with_context(|| format!("no live port sidecar for container {}", args.container))?;
            let bind = args.bind.to_string();
            let rules = pesto::list_rules(&sidecar.socket)?;
            let rule = pesto::find_rule(&rules, args.proto, &bind, args.host_port)
                .with_context(|| {
                    format!(
                        "no matching live {} forwarding on {}:{} for {}",
                        args.proto.as_str(),
                        bind,
                        args.host_port,
                        args.container
                    )
                })?;
            pesto::delete_rule(
                &sidecar.socket,
                rule.proto,
                &rule.bind,
                rule.host_port,
                rule.target_port,
            )?;
            println!(
                "removed {} {}:{} -> container:{} from {}",
                rule.proto.as_str(),
                rule.bind,
                rule.host_port,
                rule.target_port,
                args.container
            );
        }
        PortCommand::List(args) => {
            let info = podman::inspect_container(&args.container)?;
            let Some(sidecar) = existing_sidecar(&info)? else {
                return Ok(());
            };
            for rule in pesto::list_rules(Path::new(&sidecar.socket))? {
                println!(
                    "{} {}:{} -> {}",
                    rule.proto.as_str(),
                    rule.bind,
                    rule.host_port,
                    rule.target_port
                );
            }
        }
    }
    Ok(())
}
