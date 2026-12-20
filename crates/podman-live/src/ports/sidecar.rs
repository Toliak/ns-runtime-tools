use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::podman::ContainerInfo;

#[derive(Debug)]
pub struct Sidecar {
    pub socket: PathBuf,
}

struct SidecarTarget {
    netns_path: String,
    userns: OwnedFd,
    enter_userns: bool,
    socket: PathBuf,
    pidfile: PathBuf,
}

pub fn runtime_dir() -> Result<PathBuf> {
    let dir = if let Some(v) = std::env::var_os("PODMAN_LIVE_RUNTIME_DIR") {
        PathBuf::from(v)
    } else if let Some(v) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(v).join("podman-live")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".local/state/podman-live")
    } else {
        bail!("cannot determine runtime directory; set PODMAN_LIVE_RUNTIME_DIR");
    };
    fs::create_dir_all(&dir)
        .with_context(|| format!("create runtime directory {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("chmod runtime directory {}", dir.display()))?;
    Ok(dir)
}

fn open_userns_for_netns(pid: u32) -> Result<(OwnedFd, u64, u64, String)> {
    let netns_path = format!("/proc/{pid}/ns/net");
    let c = std::ffi::CString::new(netns_path.clone()).unwrap();
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error())
            .with_context(|| format!("open {netns_path}"));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } < 0 {
        return Err(io::Error::last_os_error()).context("fstat network namespace");
    }
    let ufd = unsafe { libc::ioctl(fd.as_raw_fd(), libc::NS_GET_USERNS) };
    if ufd < 0 {
        return Err(io::Error::last_os_error()).context("get owning user namespace of network namespace");
    }
    let ufd = unsafe { OwnedFd::from_raw_fd(ufd) };
    Ok((ufd, st.st_dev, st.st_ino, netns_path))
}

fn userns_identity(path: &str) -> Result<(u64, u64)> {
    let meta = fs::metadata(path).with_context(|| format!("stat {path}"))?;
    Ok((meta.dev(), meta.ino()))
}

fn target_for_container(info: &ContainerInfo) -> Result<SidecarTarget> {
    let (userns, dev, ino, netns_path) = open_userns_for_netns(info.pid)?;
    let self_id = userns_identity("/proc/self/ns/user")?;
    // The userns fd returned by NS_GET_USERNS owns the netns. It is the
    // namespace to enter; do not rely on the process's current userns
    // (nested userns setups such as bubblewrap differ).
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(userns.as_raw_fd(), &mut st) } < 0 {
        return Err(io::Error::last_os_error()).context("fstat target user namespace");
    }
    let enter_userns = (st.st_dev, st.st_ino) != self_id;
    if !enter_userns && unsafe { libc::geteuid() } != 0 {
        bail!(
            "container network namespace is not owned by a user namespace of the current user; \
             rootless container required"
        );
    }
    let dir = runtime_dir()?;
    let socket = dir.join(format!("netns-{:x}-{:x}.sock", dev, ino));
    let mut pidfile_os = socket.as_os_str().to_os_string();
    pidfile_os.push(".pid");
    let pidfile = PathBuf::from(pidfile_os);
    Ok(SidecarTarget {
        netns_path,
        userns,
        enter_userns,
        socket,
        pidfile,
    })
}

fn socket_alive(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

fn pid_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn command_line_contains(pid: i32, needle: &str) -> bool {
    let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    cmdline
        .split(|b| *b == 0)
        .any(|arg| arg == needle.as_bytes())
}

fn kill_stale_sidecar(target: &SidecarTarget) {
    if let Ok(pid_text) = fs::read_to_string(&target.pidfile) {
        if let Ok(pid) = pid_text.trim().parse::<i32>() {
            if pid_alive(pid) && command_line_contains(pid, &target.socket.to_string_lossy()) {
                unsafe { libc::kill(pid, libc::SIGTERM) };
                for _ in 0..20 {
                    if !pid_alive(pid) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }
    let _ = fs::remove_file(&target.socket);
    let _ = fs::remove_file(&target.pidfile);
}

fn spawn_sidecar(target: &SidecarTarget) -> Result<()> {
    let bin = std::env::var("PODMAN_LIVE_PASTA_BIN").unwrap_or_else(|_| "pasta".to_string());
    let mut cmd = Command::new(&bin);
    cmd.arg("--splice-only")
        .arg("--netns")
        .arg(&target.netns_path)
        .arg("-c")
        .arg(&target.socket)
        .arg("-t")
        .arg("none")
        .arg("-u")
        .arg("none")
        .arg("-T")
        .arg("none")
        .arg("-U")
        .arg("none")
        .arg("--quiet")
        .arg("-P")
        .arg(&target.pidfile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let userns_raw = target.userns.as_raw_fd();
    let enter_userns = target.enter_userns;
    unsafe {
        cmd.pre_exec(move || {
            if enter_userns {
                let rc = libc::setns(userns_raw, libc::CLONE_NEWUSER);
                if rc < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let status = cmd
        .status()
        .with_context(|| format!("start {bin} port sidecar"))?;
    if !status.success() {
        bail!("{bin} port sidecar exited with {status}");
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if socket_alive(&target.socket) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "pasta sidecar did not create control socket {}",
                target.socket.display()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn cleanup_stale_runtime_sockets(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("sock") {
            continue;
        }
        if socket_alive(&path) {
            continue;
        }
        let mut pidfile_os = path.as_os_str().to_os_string();
        pidfile_os.push(".pid");
        let pidfile = PathBuf::from(pidfile_os);
        let keep = fs::read_to_string(&pidfile)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .map(|pid| {
                pid_alive(pid)
                    && command_line_contains(pid, &path.to_string_lossy())
            })
            .unwrap_or(false);
        if !keep {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(&pidfile);
        }
    }
}

pub fn ensure_sidecar(info: &ContainerInfo) -> Result<Sidecar> {
    let target = target_for_container(info)?;
    if let Some(dir) = target.socket.parent() {
        cleanup_stale_runtime_sockets(dir);
    }
    if socket_alive(&target.socket) {
        return Ok(Sidecar {
            socket: target.socket,
        });
    }
    if target.socket.exists() {
        kill_stale_sidecar(&target);
    }
    spawn_sidecar(&target)?;
    Ok(Sidecar {
        socket: target.socket,
    })
}

pub fn existing_sidecar(info: &ContainerInfo) -> Result<Option<Sidecar>> {
    let target = target_for_container(info)?;
    if socket_alive(&target.socket) {
        Ok(Some(Sidecar {
            socket: target.socket,
        }))
    } else {
        Ok(None)
    }
}
