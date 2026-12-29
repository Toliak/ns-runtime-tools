from __future__ import annotations

import functools
import os
import shutil
import socket
import subprocess
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

import pytest

from helpers import E2EEnvironment, Guest
from vm.artifacts import ensure_kernel
from vm.build_initramfs import build as build_initramfs

ROOT = Path(__file__).resolve().parents[1]


def _cache_dir() -> Path:
    override = os.environ.get("PODMAN_LIVE_TEST_CACHE")
    return Path(override) if override else ROOT / ".tmp" / "podman-live-tests"


def _kernel_artifacts(cache: Path) -> tuple[Path, Path, str]:
    override = os.environ.get("PODMAN_LIVE_VM_KERNEL")
    if override:
        kernel = Path(override)
        release = os.environ.get("PODMAN_LIVE_VM_KERNEL_RELEASE", os.uname().release)
        modules_root = Path(os.environ.get("PODMAN_LIVE_VM_MODULES_ROOT", "/"))
        return kernel, modules_root, release
    try:
        return ensure_kernel(cache)
    except RuntimeError as error:
        pytest.fail(f"cannot prepare pinned guest kernel: {error}")


def _ready_timeout() -> float:
    override = os.environ.get("PODMAN_LIVE_VM_READY_TIMEOUT")
    if not override:
        return 180.0
    try:
        return float(override)
    except ValueError:
        pytest.fail(f"invalid PODMAN_LIVE_VM_READY_TIMEOUT: {override!r}")


def _kernel_too_old(release: str) -> bool:
    parts = []
    for part in release.split("-", 1)[0].split("."):
        if not part.isdigit():
            break
        parts.append(int(part))
    version = tuple(parts + [0, 0, 0])[:3]
    return version < (5, 12, 0)


def _require_tools() -> None:
    tools = [
        "qemu-system-x86_64",
        "cpio",
        "gzip",
        "zstd",
        "depmod",
        "modprobe",
        "tar",
        "cargo",
    ]
    if not os.environ.get("PODMAN_LIVE_GUEST_ROOTFS"):
        tools.append("podman")
    missing = [tool for tool in tools if shutil.which(tool) is None]
    if missing:
        pytest.fail(f"missing required test tools: {', '.join(missing)}")


def _cargo_env(tmp: Path) -> dict[str, str]:
    tmp.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["TMPDIR"] = str(tmp)
    return env


@functools.lru_cache(maxsize=1)
def _build_binaries() -> tuple[Path, Path, Path]:
    tmp = ROOT / ".tmp" / "cargo-tmp"
    env = _cargo_env(tmp)
    target_triple = "x86_64-unknown-linux-musl"

    nsmount_override = os.environ.get("NSMOUNT_BIN")
    podman_live_override = os.environ.get("PODMAN_LIVE_BIN")
    if nsmount_override and podman_live_override:
        nsmount = Path(nsmount_override)
        podman_live = Path(podman_live_override)
    else:
        result = subprocess.run(
            [
                "cargo",
                "build",
                "--release",
                "--target",
                target_triple,
                "--workspace",
            ],
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 0, result.stderr
        release = ROOT / "target" / target_triple / "release"
        nsmount = Path(nsmount_override) if nsmount_override else release / "nsmount"
        podman_live = (
            Path(podman_live_override) if podman_live_override else release / "podman-live"
        )

    probe_override = os.environ.get("PODMAN_LIVE_PROBE_BIN")
    if probe_override:
        probe = Path(probe_override)
    else:
        probe_env = env.copy()
        probe_env["CARGO_TARGET_DIR"] = str(ROOT / "target" / "probe")
        result = subprocess.run(
            [
                "cargo",
                "build",
                "--release",
                "--target",
                target_triple,
                "--manifest-path",
                "tests/probe/Cargo.toml",
            ],
            cwd=ROOT,
            env=probe_env,
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 0, result.stderr
        probe = ROOT / "target" / "probe" / target_triple / "release" / "podman-live-probe"

    for path in (nsmount, podman_live, probe):
        assert path.is_file(), f"binary not found at {path}"
    return nsmount, podman_live, probe


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _read_optional(path: Path) -> str:
    if not path.exists():
        return ""
    return path.read_text(errors="replace")


def _wait_ready(
    proc: subprocess.Popen[bytes],
    guest: Guest,
    serial_log: Path,
    qemu_err: Path,
) -> None:
    deadline = time.monotonic() + _ready_timeout()
    last_error = "not started"
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            pytest.fail(
                "QEMU exited early\n"
                f"--- qemu stderr ---\n{_read_optional(qemu_err)}\n"
                f"--- serial ---\n{_read_optional(serial_log)}"
            )
        try:
            guest.ping()
            import_check = guest.exec(
                [
                    "sh",
                    "-c",
                    "if [ -e /run/import.failed ]; then "
                    "cat /run/import.failed /run/import.log; exit 1; fi",
                ],
                env={"PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"},
                timeout_ms=15_000,
                check=False,
            )
            if import_check.exit_code != 0:
                pytest.fail(
                    "guest workload image import failed\n"
                    f"{import_check.stdout}\n{import_check.stderr}"
                )
            return
        except (OSError, RuntimeError, TimeoutError) as error:
            last_error = str(error)
        time.sleep(0.2)

    pytest.fail(
        f"guest did not become ready: {last_error}\n"
        f"--- qemu stderr ---\n{_read_optional(qemu_err)}\n"
        f"--- serial ---\n{_read_optional(serial_log)}"
    )


def _ensure_enabled() -> None:
    if os.environ.get("PODMAN_LIVE_E2E") != "1":
        pytest.skip("set PODMAN_LIVE_E2E=1 to run the QEMU e2e suite")
    _require_tools()


@contextmanager
def _boot_guest() -> Iterator[Guest]:
    cache = _cache_dir()
    cache.mkdir(parents=True, exist_ok=True)
    kernel, kernel_root, release = _kernel_artifacts(cache)
    if _kernel_too_old(release):
        pytest.skip(f"kernel {release} is older than the required 5.12")
    if not kernel.is_file():
        pytest.fail(f"kernel image not found: {kernel}")

    nsmount_bin, podman_live_bin, probe_bin = _build_binaries()
    boot_id = f"{os.getpid()}-{time.time_ns()}"
    initramfs = cache / f"initramfs-{boot_id}.cpio.gz"
    build_initramfs(
        cache,
        release,
        kernel_root,
        nsmount_bin,
        podman_live_bin,
        probe_bin,
        initramfs,
    )

    probe_port = _free_port()
    run_dir = cache / f"run-{boot_id}"
    run_dir.mkdir(parents=True, exist_ok=True)
    serial_log = run_dir / "serial.log"
    qemu_err = run_dir / "qemu.err"
    qemu_out = run_dir / "qemu.out"

    qemu = ["qemu-system-x86_64"]
    if Path("/dev/kvm").exists() and os.access("/dev/kvm", os.R_OK | os.W_OK):
        qemu += ["-enable-kvm", "-cpu", "host"]
    else:
        qemu += ["-accel", "tcg", "-cpu", "max"]
    qemu += [
        "-m",
        "2048",
        "-smp",
        "2",
        "-kernel",
        str(kernel),
        "-initrd",
        str(initramfs),
        "-append",
        "console=ttyS0 rdinit=/init panic=-1",
        "-display",
        "none",
        "-serial",
        "file:" + str(serial_log),
        "-monitor",
        "none",
        "-no-reboot",
        "-netdev",
        f"user,id=net0,hostfwd=tcp:127.0.0.1:{probe_port}-:9090",
        "-device",
        "virtio-net-pci,netdev=net0",
    ]

    with qemu_out.open("wb") as out, qemu_err.open("wb") as err:
        proc = subprocess.Popen(qemu, stdout=out, stderr=err)
    guest = Guest(
        probe_port=probe_port,
        run_dir=str(run_dir),
        serial_log=str(serial_log),
    )
    try:
        _wait_ready(proc, guest, serial_log, qemu_err)
        yield guest
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


@pytest.fixture(scope="session")
def guest() -> Iterator[Guest]:
    _ensure_enabled()
    with _boot_guest() as running:
        yield running


@pytest.fixture
def env(guest: Guest, request: pytest.FixtureRequest) -> Iterator[E2EEnvironment]:
    environment = E2EEnvironment(guest, request.node.name)
    environment.setup()
    try:
        yield environment
    finally:
        environment.cleanup()
