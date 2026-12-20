use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::process::Command;

#[derive(Clone, Debug)]
pub struct ContainerInfo {
    pub pid: u32,
}

fn podman_bin() -> String {
    std::env::var("PODMAN_BIN").unwrap_or_else(|_| "podman".to_string())
}

pub fn inspect_container(reference: &str) -> Result<ContainerInfo> {
    let bin = podman_bin();
    let output = Command::new(&bin)
        .args(["container", "inspect", reference])
        .output()
        .with_context(|| format!("run {bin} container inspect {reference}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "podman container inspect {reference} failed: {}",
            stderr.trim()
        );
    }
    let json: Value = serde_json::from_slice(&output.stdout)
        .context("parse podman container inspect JSON")?;
    let obj = json
        .as_array()
        .and_then(|a| a.first())
        .context("podman inspect returned no container")?;
    let running = obj
        .pointer("/State/Running")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pid = obj
        .pointer("/State/Pid")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if !running || pid == 0 {
        bail!("container {reference} is not running (pid={pid})");
    }
    if pid > u32::MAX as u64 {
        bail!("container {reference} has invalid pid {pid}");
    }
    Ok(ContainerInfo { pid: pid as u32 })
}

pub fn target_for_container(reference: &str) -> Result<(ContainerInfo, nsmount::Target)> {
    let info = inspect_container(reference)?;
    let target = nsmount::Target::Pid(info.pid);
    Ok((info, target))
}
