from __future__ import annotations

import json
import re
import secrets
import socket
import time
from dataclasses import dataclass
from typing import Any

WORKLOAD_IMAGE = "localhost/podman-live-test:latest"
TESTER_HOME = "/home/tester"
GUEST_PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"


@dataclass
class CommandResult:
    exit_code: int
    stdout: str
    stderr: str


class ProbeClient:
    def __init__(self, port: int) -> None:
        self.port = port

    def request(self, op: str, **params: Any) -> dict[str, Any]:
        payload = {"op": op, **params}
        data = json.dumps(payload).encode() + b"\n"
        with socket.create_connection(("127.0.0.1", self.port), timeout=180) as sock:
            sock.settimeout(180)
            sock.sendall(data)
            reader = sock.makefile("rb")
            try:
                line = reader.readline()
            finally:
                reader.close()
        if not line:
            raise RuntimeError(f"probe closed connection for op {op!r}")
        response = json.loads(line)
        if not response.get("ok"):
            raise RuntimeError(f"probe op {op!r} failed: {response.get('error', response)}")
        return response


class Guest:
    def __init__(self, *, probe_port: int, run_dir: str, serial_log: str) -> None:
        self.probe_port = probe_port
        self.run_dir = run_dir
        self.serial_log = serial_log
        self.probe = ProbeClient(probe_port)

    def ping(self) -> None:
        self.probe.request("ping")

    def exec(
        self,
        argv: list[str],
        *,
        env: dict[str, str],
        cwd: str | None = None,
        timeout_ms: int = 120_000,
        check: bool = True,
    ) -> CommandResult:
        params: dict[str, Any] = {
            "argv": argv,
            "env": env,
            "timeout_ms": timeout_ms,
        }
        if cwd is not None:
            params["cwd"] = cwd
        response = self.probe.request("exec", **params)
        result = CommandResult(
            exit_code=int(response["exit_code"]),
            stdout=str(response["stdout"]),
            stderr=str(response["stderr"]),
        )
        if check and result.exit_code != 0:
            raise AssertionError(
                f"command failed ({result.exit_code}): {' '.join(argv)}\n"
                f"--- stdout ---\n{result.stdout}\n"
                f"--- stderr ---\n{result.stderr}"
            )
        return result

    def spawn(
        self,
        argv: list[str],
        *,
        env: dict[str, str],
        cwd: str | None = None,
        stdout: str | None = None,
        stderr: str | None = None,
    ) -> int:
        params: dict[str, Any] = {"argv": argv, "env": env}
        if cwd is not None:
            params["cwd"] = cwd
        if stdout is not None:
            params["stdout"] = stdout
        if stderr is not None:
            params["stderr"] = stderr
        response = self.probe.request("spawn", **params)
        return int(response["pid"])

    def kill(self, pid: int, signal: int = 15, *, group: bool = True) -> bool:
        response = self.probe.request("kill", pid=pid, signal=signal, group=group)
        return bool(response["killed"])

    def alive(self, pid: int) -> bool:
        return bool(self.probe.request("alive", pid=pid)["alive"])

    def mkdirp(self, path: str, *, mode: int | None = None) -> None:
        params: dict[str, Any] = {"path": path}
        if mode is not None:
            params["mode"] = mode
        self.probe.request("mkdirp", **params)

    def writefile(self, path: str, content: str, *, mode: int | None = None) -> None:
        params: dict[str, Any] = {"path": path, "content": content}
        if mode is not None:
            params["mode"] = mode
        self.probe.request("write", **params)

    def symlink(self, link: str, target: str) -> None:
        self.probe.request("symlink", path=link, target=target)

    def chmod(self, path: str, mode: int) -> None:
        self.probe.request("chmod", path=path, mode=mode)

    def remove(self, path: str) -> None:
        self.probe.request("remove", path=path)

    def read(self, path: str) -> str:
        return str(self.probe.request("read", path=path)["content"])

    def find_pid(self, argv: list[str]) -> int:
        return int(self.probe.request("find_pid", argv=argv)["pid"])

    def wait_find_pid(self, argv: list[str], timeout: float = 10.0) -> int:
        deadline = time.monotonic() + timeout
        last_error: Exception | None = None
        while time.monotonic() < deadline:
            try:
                return self.find_pid(argv)
            except RuntimeError as error:
                last_error = error
                time.sleep(0.05)
        raise AssertionError(f"process not found: {' '.join(argv)}: {last_error}")

    def tcp_expect(self, port: int, expected: str) -> None:
        self.probe.request("tcp_expect", port=port, expected=expected)

    def tcp_refuse(self, port: int) -> None:
        self.probe.request("tcp_refuse", port=port)

    def udp_expect(self, port: int, expected: str) -> None:
        self.probe.request("udp_expect", port=port, expected=expected)


class E2EEnvironment:
    def __init__(self, guest: Guest, test_name: str) -> None:
        self.guest = guest
        slug = re.sub(r"[^a-zA-Z0-9]+", "-", test_name).strip("-").lower()
        self.token = secrets.token_hex(4)
        self.id = f"{slug[:30]}-{self.token}"
        self.work = f"/home/tester/work/{self.id}"
        self.base = f"/run/podman-live-tests/{self.id}"
        self.tmp = f"{self.base}/tmp"
        self.runtime_dir = f"{self.base}/run"
        self.logs = f"{self.base}/logs"
        self.spawned: list[int] = []
        self.containers: list[str] = []
        self.spawn_counter = 0
        self.base_env = {
            "HOME": TESTER_HOME,
            "XDG_RUNTIME_DIR": self.runtime_dir,
            "XDG_CONFIG_HOME": f"{TESTER_HOME}/.config",
            "PODMAN_LIVE_RUNTIME_DIR": self.runtime_dir,
            "TMPDIR": self.tmp,
            "PATH": GUEST_PATH,
        }

    def setup(self) -> None:
        for path in (self.work, self.tmp, self.runtime_dir, self.logs):
            self.guest.mkdirp(path)
        self.guest.chmod(self.runtime_dir, 0o700)

    def env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        merged = dict(self.base_env)
        if extra:
            merged.update(extra)
        return merged

    def run(
        self,
        argv: list[str],
        *,
        extra_env: dict[str, str] | None = None,
        cwd: str | None = None,
        timeout_ms: int = 120_000,
        check: bool = True,
    ) -> CommandResult:
        return self.guest.exec(
            argv,
            env=self.env(extra_env),
            cwd=cwd,
            timeout_ms=timeout_ms,
            check=check,
        )

    def spawn(
        self,
        argv: list[str],
        *,
        name: str = "proc",
        extra_env: dict[str, str] | None = None,
        cwd: str | None = None,
        stdout: str | None = None,
        stderr: str | None = None,
    ) -> int:
        self.spawn_counter += 1
        stem = f"{self.logs}/{self.spawn_counter}-{name}"
        pid = self.guest.spawn(
            argv,
            env=self.env(extra_env),
            cwd=cwd,
            stdout=stdout if stdout is not None else stem + ".out",
            stderr=stderr if stderr is not None else stem + ".err",
        )
        self.spawned.append(pid)
        return pid

    def wait_gone(self, pid: int, timeout: float = 10.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if not self.guest.alive(pid):
                return
            time.sleep(0.05)
        raise AssertionError(f"process {pid} did not exit within {timeout}s")

    def nsmount(self, *args: str, check: bool = True) -> CommandResult:
        return self.run(["/usr/local/bin/nsmount", *args], check=check)

    def podman_live(self, *args: str, check: bool = True) -> CommandResult:
        return self.run(["/usr/local/bin/podman-live", *args], check=check)

    def podman(self, *args: str, check: bool = True) -> CommandResult:
        return self.run(["podman", *args], check=check)

    def run_container(self, suffix: str, command: str) -> str:
        name = f"pl-{self.token}-{suffix}"
        self.podman(
            "run",
            "-d",
            "--name",
            name,
            "--rm",
            WORKLOAD_IMAGE,
            "sh",
            "-c",
            command,
        )
        self.containers.append(name)
        return name

    def container_pid(self, name: str) -> int:
        result = self.podman("inspect", name, "--format", "{{.State.Pid}}")
        return int(result.stdout.strip())

    def podman_exec(self, name: str, *argv: str, check: bool = True) -> CommandResult:
        return self.podman("exec", name, *argv, check=check)

    def start_bwrap(self) -> int:
        sleep_secs = 20_000 + secrets.randbelow(20_000)
        self.spawn(
            [
                "bwrap",
                "--unshare-all",
                "--die-with-parent",
                "--cap-drop",
                "ALL",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/bin",
                "/bin",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib64",
                "/lib64",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/data",
                "/usr/bin/sleep",
                str(sleep_secs),
            ],
            name="bwrap",
        )
        return self.guest.wait_find_pid(["/usr/bin/sleep", str(sleep_secs)])

    def in_bwrap(self, pid: int, *argv: str, check: bool = True) -> CommandResult:
        return self.run(
            [
                "nsenter",
                "-t",
                str(pid),
                "-U",
                "-m",
                "--preserve-credentials",
                "--",
                *argv,
            ],
            check=check,
        )

    def cleanup(self) -> None:
        for pid in self.spawned:
            try:
                self.guest.kill(pid, 15, group=True)
            except Exception:
                pass
        time.sleep(0.1)
        for pid in self.spawned:
            try:
                self.guest.kill(pid, 9, group=True)
            except Exception:
                pass
        for name in self.containers:
            try:
                self.podman("rm", "-f", name, check=False)
            except Exception:
                pass
        script = (
            'for pf in "$PODMAN_LIVE_RUNTIME_DIR"/*.pid; do '
            '[ -f "$pf" ] || continue; '
            'p=$(cat "$pf" 2>/dev/null || true); '
            '[ -n "$p" ] || continue; '
            'if [ -r "/proc/$p/cmdline" ]; then '
            "cmd=$(tr '\\0' ' ' < \"/proc/$p/cmdline\" 2>/dev/null || true); "
            'case "$cmd" in '
            '*"$PODMAN_LIVE_RUNTIME_DIR"*) kill "$p" 2>/dev/null || true ;; '
            "esac; "
            "fi; done"
        )
        try:
            self.guest.exec(
                ["sh", "-c", script],
                env=self.env(),
                timeout_ms=30_000,
                check=False,
            )
        except Exception:
            pass
        for path in (self.work, self.base):
            try:
                self.guest.remove(path)
            except Exception:
                pass
