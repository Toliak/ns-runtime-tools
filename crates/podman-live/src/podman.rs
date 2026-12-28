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

pub fn completion_candidates() -> Vec<String> {
    let bin = podman_bin();
    let Ok(output) = Command::new(&bin)
        .args(["ps", "--format", "{{.Names}} {{.ID}}"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_completion_candidates(&output.stdout)
}

fn parse_completion_candidates(stdout: &[u8]) -> Vec<String> {
    let mut candidates = Vec::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        let mut fields = line.split_whitespace();
        let (Some(name), Some(id), None) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if name.contains(':') || id.contains(':') {
            continue;
        }
        let short_id: String = id.chars().take(12).collect();
        candidates.push(format!("{name}:{short_id}"));
        if short_id != name {
            candidates.push(format!("{short_id}:{name}"));
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_completion_candidates_from_podman_ps() {
        let output = b"app 0123456789abcdef0123456789abcdef\n\
                       worker deadbeefcafebabe\n";
        assert_eq!(
            parse_completion_candidates(output),
            vec![
                "app:0123456789ab",
                "0123456789ab:app",
                "worker:deadbeefcafe",
                "deadbeefcafe:worker",
            ]
        );
    }

    #[test]
    fn skips_malformed_completion_lines() {
        let output = b"\napp\nno-id extra trailing\nvalid 1234567890abcdef\n";
        assert_eq!(
            parse_completion_candidates(output),
            vec!["valid:1234567890ab", "1234567890ab:valid"]
        );
    }
}
