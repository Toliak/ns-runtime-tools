use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream, UdpSocket},
    os::{
        unix::{
            fs::PermissionsExt,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{anyhow, bail, Context as _, Result};
use serde::Deserialize;
use serde_json::{json, Value};

const TESTER_USER: &str = "tester";
const TESTER_UID: u32 = 1000;
const TESTER_GID: u32 = 1000;

#[derive(Deserialize)]
struct Request {
    op: String,
    #[serde(default)]
    argv: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
    path: Option<String>,
    content: Option<String>,
    target: Option<String>,
    mode: Option<u32>,
    pid: Option<i32>,
    signal: Option<i32>,
    group: Option<bool>,
    port: Option<u16>,
    expected: Option<String>,
    stdout: Option<String>,
    stderr: Option<String>,
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("serve") {
        bail!("usage: podman-live-probe serve --listen ADDR");
    }
    let listen = parse_flag(&args[2..], "--listen")?;
    serve(&listen)
}

fn parse_flag(args: &[String], flag: &str) -> Result<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter
                .next()
                .cloned()
                .ok_or_else(|| anyhow!("missing value for {flag}"));
        }
    }
    bail!("missing required {flag}")
}

fn serve(listen: &str) -> Result<()> {
    let listener =
        std::net::TcpListener::bind(listen).with_context(|| format!("bind probe on {listen}"))?;
    eprintln!("podman-live-probe listening on {listen}");

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                if let Err(err) = handle_connection(stream) {
                    eprintln!("probe connection failed: {err:#}");
                }
            }
            Err(err) => eprintln!("probe accept failed: {err}"),
        }
    }
    Ok(())
}

fn handle_connection(stream: TcpStream) -> Result<()> {
    let reader_stream = stream.try_clone().context("clone probe stream")?;
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();
    reader.read_line(&mut line).context("read request line")?;
    if line.trim().is_empty() {
        return Ok(());
    }

    let response = match serde_json::from_str::<Request>(line.trim()) {
        Ok(request) => match dispatch(request) {
            Ok(mut value) => {
                if let Value::Object(ref mut map) = value {
                    map.insert("ok".to_string(), Value::Bool(true));
                }
                value
            }
            Err(err) => json!({"ok": false, "error": format!("{err:#}")}),
        },
        Err(err) => json!({"ok": false, "error": format!("invalid request: {err}")}),
    };

    let mut stream = stream;
    serde_json::to_writer(&mut stream, &response)?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}

fn reap_children() {
    loop {
        let mut status = 0;
        let rc = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if rc <= 0 {
            break;
        }
    }
}

fn dispatch(req: Request) -> Result<Value> {
    reap_children();
    match req.op.as_str() {
        "ping" => Ok(json!({})),
        "exec" => exec_command(req),
        "spawn" => spawn_command(req),
        "kill" => kill_process(req),
        "alive" => alive(req),
        "mkdirp" => mkdirp(req),
        "write" => write_file(req),
        "symlink" => make_symlink(req),
        "chmod" => chmod_path(req),
        "remove" => remove_path(req),
        "read" => read_file(req),
        "find_pid" => find_pid(req),
        "tcp_expect" => tcp_expect(req),
        "tcp_refuse" => tcp_refuse(req),
        "udp_expect" => udp_expect(req),
        other => bail!("unknown operation: {other}"),
    }
}

fn require(value: Option<String>, name: &str) -> Result<String> {
    value.ok_or_else(|| anyhow!("missing field: {name}"))
}

fn configure_child(cmd: &mut Command, req: &Request) {
    cmd.env_clear();
    for (key, value) in &req.env {
        cmd.env(key, value);
    }
    if let Some(cwd) = req.cwd.as_deref() {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGCHLD, libc::SIG_DFL);
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            let user = CString::new(TESTER_USER).expect("static tester name");
            if libc::initgroups(user.as_ptr(), TESTER_GID as libc::gid_t) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::setgid(TESTER_GID as libc::gid_t) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::setuid(TESTER_UID as libc::uid_t) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn exec_command(req: Request) -> Result<Value> {
    if req.argv.is_empty() {
        bail!("exec requires argv");
    }
    let mut command = if let Some(timeout_ms) = req.timeout_ms {
        let mut cmd = Command::new("timeout");
        let secs = timeout_ms.div_ceil(1000).max(1);
        cmd.arg(format!("{secs}s")).args(&req.argv);
        cmd
    } else {
        let mut cmd = Command::new(&req.argv[0]);
        cmd.args(&req.argv[1..]);
        cmd
    };
    configure_child(&mut command, &req);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = command.output().context("spawn command")?;
    let code = output
        .status
        .code()
        .or_else(|| output.status.signal().map(|signal| -signal))
        .unwrap_or(-1);
    Ok(json!({
        "exit_code": code,
        "stdout": String::from_utf8_lossy(&output.stdout),
        "stderr": String::from_utf8_lossy(&output.stderr),
    }))
}

fn open_log(path: Option<&str>) -> Result<Option<fs::File>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("open log {path}"))?;
    Ok(Some(file))
}

fn spawn_command(req: Request) -> Result<Value> {
    if req.argv.is_empty() {
        bail!("spawn requires argv");
    }
    let mut command = Command::new(&req.argv[0]);
    command.args(&req.argv[1..]);
    configure_child(&mut command, &req);
    if let Some(file) = open_log(req.stdout.as_deref())? {
        command.stdout(Stdio::from(file));
    } else {
        command.stdout(Stdio::null());
    }
    if let Some(file) = open_log(req.stderr.as_deref())? {
        command.stderr(Stdio::from(file));
    } else {
        command.stderr(Stdio::null());
    }
    let child = command.spawn().context("spawn background command")?;
    Ok(json!({"pid": child.id()}))
}

fn kill_process(req: Request) -> Result<Value> {
    let pid = req.pid.ok_or_else(|| anyhow!("missing field: pid"))?;
    let signal = req.signal.unwrap_or(libc::SIGTERM);
    let group = req.group.unwrap_or(true);
    let target = if group { -pid } else { pid };
    let rc = unsafe { libc::kill(target, signal) };
    if rc == -1 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(json!({"killed": false}));
        }
        return Err(err).context("kill process");
    }
    Ok(json!({"killed": true}))
}

fn alive(req: Request) -> Result<Value> {
    let pid = req.pid.ok_or_else(|| anyhow!("missing field: pid"))?;
    let rc = unsafe { libc::kill(pid, 0) };
    let alive = rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    Ok(json!({"alive": alive}))
}

fn chown_tester(path: &Path, follow: bool) -> Result<()> {
    let cpath = CString::new(path.as_os_str().as_encoded_bytes())
        .with_context(|| format!("path contains NUL: {}", path.display()))?;
    let rc = unsafe {
        if follow {
            libc::chown(cpath.as_ptr(), TESTER_UID, TESTER_GID)
        } else {
            libc::lchown(cpath.as_ptr(), TESTER_UID, TESTER_GID)
        }
    };
    if rc == -1 {
        return Err(io::Error::last_os_error())
            .with_context(|| format!("chown {}", path.display()));
    }
    Ok(())
}

fn mkdirp(req: Request) -> Result<Value> {
    let raw = require(req.path, "path")?;
    let path = PathBuf::from(&raw);
    fs::create_dir_all(&path).with_context(|| format!("mkdir -p {raw}"))?;
    let mut current = path.as_path();
    while current.is_absolute() {
        let text = current.to_string_lossy();
        if text == "/home/tester" || text == "/run/podman-live-tests" {
            chown_tester(current, true)?;
            break;
        }
        if !(text.starts_with("/home/tester/") || text.starts_with("/run/podman-live-tests/")) {
            break;
        }
        chown_tester(current, true)?;
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent;
    }
    if let Some(mode) = req.mode {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    Ok(json!({}))
}

fn write_file(req: Request) -> Result<Value> {
    let path = require(req.path, "path")?;
    let content = req.content.unwrap_or_default();
    let mode = req.mode.unwrap_or(0o644);
    fs::write(&path, content.as_bytes()).with_context(|| format!("write {path}"))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("chmod {path}"))?;
    chown_tester(Path::new(&path), true)?;
    Ok(json!({}))
}

fn make_symlink(req: Request) -> Result<Value> {
    let link = require(req.path, "path")?;
    let target = require(req.target, "target")?;
    std::os::unix::fs::symlink(&target, &link)
        .with_context(|| format!("symlink {link} -> {target}"))?;
    chown_tester(Path::new(&link), false)?;
    Ok(json!({}))
}

fn chmod_path(req: Request) -> Result<Value> {
    let path = require(req.path, "path")?;
    let mode = req.mode.ok_or_else(|| anyhow!("missing field: mode"))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("chmod {path}"))?;
    chown_tester(Path::new(&path), true)?;
    Ok(json!({}))
}

fn remove_path(req: Request) -> Result<Value> {
    let path = require(req.path, "path")?;
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        Err(err) => return Err(err).with_context(|| format!("stat {path}")),
    };
    if meta.is_dir() {
        fs::remove_dir_all(&path).with_context(|| format!("remove dir {path}"))?;
    } else {
        fs::remove_file(&path).with_context(|| format!("remove file {path}"))?;
    }
    Ok(json!({}))
}

fn read_file(req: Request) -> Result<Value> {
    let path = require(req.path, "path")?;
    let content = fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
    Ok(json!({"content": content}))
}

fn find_pid(req: Request) -> Result<Value> {
    if req.argv.is_empty() {
        bail!("find_pid requires argv");
    }
    let mut needle = Vec::new();
    for arg in &req.argv {
        needle.extend_from_slice(arg.as_bytes());
        needle.push(0);
    }
    for entry in fs::read_dir("/proc").context("read /proc")? {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name.parse::<i32>() else {
            continue;
        };
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if cmdline == needle {
            return Ok(json!({"pid": pid}));
        }
    }
    bail!("process not found: {:?}", req.argv);
}

fn tcp_expect(req: Request) -> Result<Value> {
    let port = req.port.ok_or_else(|| anyhow!("missing field: port"))?;
    let expected = req.expected.unwrap_or_default();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .with_context(|| format!("connect tcp 127.0.0.1:{port}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = [0u8; 256];
    let count = stream.read(&mut buf).context("read tcp reply")?;
    let data = String::from_utf8_lossy(&buf[..count]).trim().to_string();
    if data != expected {
        bail!("unexpected TCP reply {data:?} != {expected:?}");
    }
    Ok(json!({"data": data}))
}

fn tcp_refuse(req: Request) -> Result<Value> {
    let port = req.port.ok_or_else(|| anyhow!("missing field: port"))?;
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    match TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
        Ok(_) => bail!("connection to port {port} unexpectedly succeeded"),
        Err(_) => Ok(json!({})),
    }
}

fn udp_expect(req: Request) -> Result<Value> {
    let port = req.port.ok_or_else(|| anyhow!("missing field: port"))?;
    let expected = req.expected.unwrap_or_default();
    let socket = UdpSocket::bind("0.0.0.0:0").context("bind udp socket")?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    socket
        .send_to(b"ping", format!("127.0.0.1:{port}"))
        .with_context(|| format!("send udp to 127.0.0.1:{port}"))?;
    let mut buf = [0u8; 256];
    let (count, _) = socket.recv_from(&mut buf).context("receive udp reply")?;
    let data = String::from_utf8_lossy(&buf[..count]).trim().to_string();
    if data != expected {
        bail!("unexpected UDP reply {data:?} != {expected:?}");
    }
    Ok(json!({"data": data}))
}
