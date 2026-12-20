use std::ffi::OsString;
use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub fn as_str(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Proto::Tcp => "-t",
            Proto::Udp => "-u",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PortRule {
    pub proto: Proto,
    pub bind: String,
    pub host_port: u16,
    pub target_port: u16,
}

fn pesto_bin() -> String {
    std::env::var("PODMAN_LIVE_PESTO_BIN").unwrap_or_else(|_| "pesto".to_string())
}

fn run_pesto<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let bin = pesto_bin();
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let output = Command::new(&bin)
        .args(&args)
        .output()
        .with_context(|| format!("run {bin}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = stderr.trim();
        let message = if detail.is_empty() { stdout.trim() } else { detail };
        bail!("{bin} failed ({}): {message}", output.status);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn spec(bind: &str, host_port: u16, target_port: u16) -> String {
    format!("{bind}/{host_port}:{target_port}")
}

pub fn add_rule(
    socket: &Path,
    proto: Proto,
    bind: IpAddr,
    host_port: u16,
    target_port: u16,
) -> Result<()> {
    let bind = bind.to_string();
    let spec = spec(&bind, host_port, target_port);
    run_pesto([
        OsString::from("-A"),
        OsString::from(proto.flag()),
        OsString::from(&spec),
        socket.as_os_str().to_os_string(),
    ])?;
    Ok(())
}

pub fn delete_rule(socket: &Path, proto: Proto, bind: &str, host_port: u16, target_port: u16) -> Result<()> {
    let spec = spec(bind, host_port, target_port);
    run_pesto([
        OsString::from("-D"),
        OsString::from(proto.flag()),
        OsString::from(&spec),
        socket.as_os_str().to_os_string(),
    ])?;
    Ok(())
}

pub fn list_rules(socket: &Path) -> Result<Vec<PortRule>> {
    let output = run_pesto([
        OsString::from("-s"),
        socket.as_os_str().to_os_string(),
    ])?;
    Ok(parse_rules(&output))
}

fn parse_rules(output: &str) -> Vec<PortRule> {
    let mut rules = Vec::new();
    let mut in_host = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed == "HOST" {
            in_host = true;
            continue;
        }
        if trimmed == "SPLICE" {
            in_host = false;
            continue;
        }
        if !in_host || !(trimmed.starts_with("TCP ") || trimmed.starts_with("UDP ")) {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 4 || tokens[2] != "=>" {
            continue;
        }
        let proto = if tokens[0] == "TCP" { Proto::Tcp } else { Proto::Udp };
        let Some((bind, host_port)) = parse_host_token(tokens[1]) else {
            continue;
        };
        let Some(target_port) = tokens[3].parse::<u16>().ok() else {
            continue;
        };
        rules.push(PortRule {
            proto,
            bind,
            host_port,
            target_port,
        });
    }
    rules
}

fn parse_host_token(token: &str) -> Option<(String, u16)> {
    // Expected forms: [127.0.0.1]:8080, [*]:8080, [0.0.0.0]:8080
    if let Some(rest) = token.strip_prefix('[') {
        let end = rest.find("]:")?;
        let bind = rest[..end].to_string();
        let port = rest[end + 2..].parse::<u16>().ok()?;
        return Some((bind, port));
    }
    // Fallback without brackets: address:port (useful for unusual pesto versions).
    let idx = token.rfind(':')?;
    let bind = token[..idx].to_string();
    let port = token[idx + 1..].parse::<u16>().ok()?;
    Some((bind, port))
}

pub fn find_rule(
    rules: &[PortRule],
    proto: Proto,
    bind: &str,
    host_port: u16,
) -> Option<PortRule> {
    rules
        .iter()
        .find(|r| {
            r.proto == proto
                && r.host_port == host_port
                && (r.bind == bind || (bind == "0.0.0.0" && r.bind == "*"))
        })
        .cloned()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_tokens() {
        assert_eq!(
            parse_host_token("[127.0.0.1]:8080"),
            Some(("127.0.0.1".into(), 8080))
        );
        assert_eq!(parse_host_token("[*]:19102"), Some(("*".into(), 19102)));
        assert_eq!(parse_host_token("[::1]:8080"), Some(("::1".into(), 8080)));
        assert_eq!(parse_host_token("bad"), None);
    }

    #[test]
    fn parses_pesto_show_output() {
        let out = "\
passt/pasta configuration (/run/netns.sock)
  HOST
    TCP [127.0.0.1]:19091  =>  18081
    UDP [0.0.0.0]:19092  =>  18082
    TCP [*]:19093  =>  18093
  SPLICE
    TCP [*]%lo:1-32767  =>  1-32767  (best effort) (auto-scan)
";
        let rules = parse_rules(out);
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0].proto, Proto::Tcp);
        assert_eq!(rules[0].bind, "127.0.0.1");
        assert_eq!(rules[0].host_port, 19091);
        assert_eq!(rules[0].target_port, 18081);
        assert_eq!(rules[1].proto, Proto::Udp);
        assert_eq!(rules[1].bind, "0.0.0.0");
        assert_eq!(rules[2].bind, "*");
    }

    #[test]
    fn finds_matching_rule() {
        let rules = vec![
            PortRule {
                proto: Proto::Tcp,
                bind: "127.0.0.1".into(),
                host_port: 8080,
                target_port: 80,
            },
            PortRule {
                proto: Proto::Udp,
                bind: "127.0.0.1".into(),
                host_port: 8080,
                target_port: 53,
            },
        ];
        let found = find_rule(&rules, Proto::Tcp, "127.0.0.1", 8080).unwrap();
        assert_eq!(found.target_port, 80);
        assert!(find_rule(&rules, Proto::Tcp, "0.0.0.0", 8080).is_none());
    }
}
