#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import lzma
import os
import shutil
import subprocess
from pathlib import Path

DEBIAN_DEFAULT_IMAGE = (
    "debian:sid@sha256:b0f6e1fc2c96ae35458c7cb139100f2453c68977d8962bf7d25b0ab06dea6225"
)
DEBIAN_IMAGE = os.environ.get("PODMAN_LIVE_DEBIAN_IMAGE", DEBIAN_DEFAULT_IMAGE)
DEBIAN_SNAPSHOT = os.environ.get("PODMAN_LIVE_DEBIAN_SNAPSHOT", "20261216T213440Z")
DEBIAN_ARCHIVE_URL = f"http://snapshot.debian.org/archive/debian/{DEBIAN_SNAPSHOT}/"
GUEST_PACKAGES = [
    "podman",
    "bubblewrap",
    "passt",
    "util-linux",
    "uidmap",
    "iproute2",
    "kmod",
    "socat",
    "passwd",
    "netavark",
    "aardvark-dns",
]
WORKLOAD_PACKAGES = ["socat"]
STAMP_VERSION = "3"
GUEST_ROOTFS_MARKER = "guest-rootfs.stamp"
GUEST_ROOTFS_TAR = "guest-rootfs.tar"
WORKLOAD_ROOTFS_TAR = "workload-rootfs.tar"


def _run(
    cmd: list[str], *, env: dict[str, str] | None = None, stdout=None
) -> subprocess.CompletedProcess:
    result = subprocess.run(
        cmd,
        env=env,
        stdout=stdout if stdout is not None else subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=stdout is None,
        check=False,
    )
    if result.returncode != 0:
        stderr = result.stderr
        if isinstance(stderr, bytes):
            stderr = stderr.decode(errors="replace")
        raise RuntimeError(f"command failed ({result.returncode}): {' '.join(cmd)}\n{stderr}")
    return result


def _builder_env(cache: Path) -> dict[str, str]:
    tmp = cache / "tmp"
    tmp.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["TMPDIR"] = str(tmp)
    return env


def _podman(cache: Path) -> list[str]:
    builder = cache / "builder"
    storage = builder / "storage"
    runroot = builder / "run"
    storage.mkdir(parents=True, exist_ok=True)
    runroot.mkdir(parents=True, exist_ok=True)
    return [
        "podman",
        "--root",
        str(storage),
        "--runroot",
        str(runroot),
        "--storage-driver",
        "vfs",
    ]


def _stamp_payload() -> dict[str, object]:
    return {
        "version": STAMP_VERSION,
        "image": DEBIAN_IMAGE,
        "snapshot": DEBIAN_SNAPSHOT,
        "guest_packages": GUEST_PACKAGES,
        "workload_packages": WORKLOAD_PACKAGES,
    }


def _rootfs_is_cached(cache: Path) -> bool:
    marker = cache / GUEST_ROOTFS_MARKER
    guest_tar = cache / GUEST_ROOTFS_TAR
    workload_tar = cache / WORKLOAD_ROOTFS_TAR
    if not marker.is_file() or not guest_tar.is_file() or not workload_tar.is_file():
        return False
    try:
        return json.loads(marker.read_text()) == _stamp_payload()
    except (OSError, json.JSONDecodeError):
        return False


def _install_packages_script(packages: list[str], setup_guest: bool) -> str:
    quoted = " ".join(packages)
    apt_source = (
        "deb [check-valid-until=no "
        "signed-by=/usr/share/keyrings/debian-archive-keyring.pgp] "
        f"{DEBIAN_ARCHIVE_URL} sid main"
    )
    lines = [
        "set -eu",
        "export DEBIAN_FRONTEND=noninteractive",
        "rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*",
        f"printf '%s\\n' '{apt_source}' > /etc/apt/sources.list",
        "apt-get update",
        f"apt-get install -y --no-install-recommends {quoted}",
    ]
    if setup_guest:
        lines += [
            "useradd --uid 1000 --create-home --shell /bin/sh tester",
            "echo 'tester:100000:65536' > /etc/subuid",
            "echo 'tester:100000:65536' > /etc/subgid",
            "mkdir -p /home/tester/.config/containers",
            (
                "printf '[storage]\\ndriver = \"vfs\"\\n' "
                "> /home/tester/.config/containers/storage.conf"
            ),
            (
                'printf \'[engine]\\ncgroup_manager = "cgroupfs"\\nevents_logger = "file"\\n'
                '[containers]\\ncgroups = "disabled"\\n\' '
                "> /home/tester/.config/containers/containers.conf"
            ),
            "if [ -e /usr/bin/newuidmap ]; then chmod 4755 /usr/bin/newuidmap; fi",
            "if [ -e /usr/bin/newgidmap ]; then chmod 4755 /usr/bin/newgidmap; fi",
        ]
    lines += [
        "rm -rf /var/lib/apt/lists/*",
        "rm -rf /var/cache/apt/archives/*.deb /var/cache/apt/archives/partial/*",
        "rm -rf /tmp/*",
    ]
    return "\n".join(lines)


def _export_container(cache: Path, image: str, name: str, script: str, output: Path) -> None:
    podman = _podman(cache)
    env = _builder_env(cache)
    partial = output.with_suffix(output.suffix + ".part")
    _run(podman + ["rm", "-f", name], env=env)
    try:
        _run(
            podman
            + [
                "run",
                "--name",
                name,
                "--network=host",
                image,
                "sh",
                "-c",
                script,
            ],
            env=env,
        )
        with partial.open("wb") as handle:
            _run(podman + ["export", name], env=env, stdout=handle)
        partial.replace(output)
    finally:
        _run(podman + ["rm", "-f", name], env=env)


def ensure_rootfs(cache: Path) -> tuple[Path, Path]:
    cache.mkdir(parents=True, exist_ok=True)
    guest_override = os.environ.get("PODMAN_LIVE_GUEST_ROOTFS")
    workload_override = os.environ.get("PODMAN_LIVE_WORKLOAD_ROOTFS")
    guest_tar = Path(guest_override) if guest_override else cache / GUEST_ROOTFS_TAR
    workload_tar = Path(workload_override) if workload_override else cache / WORKLOAD_ROOTFS_TAR

    if guest_override and workload_override:
        if not guest_tar.is_file():
            raise RuntimeError(f"guest rootfs override not found: {guest_tar}")
        if not workload_tar.is_file():
            raise RuntimeError(f"workload rootfs override not found: {workload_tar}")
        return guest_tar, workload_tar

    if not guest_override and not workload_override and _rootfs_is_cached(cache):
        return guest_tar, workload_tar

    if not shutil.which("podman"):
        raise RuntimeError("host rootless podman is required to build the Debian guest rootfs")
    podman = _podman(cache)
    env = _builder_env(cache)
    _run(podman + ["pull", DEBIAN_IMAGE], env=env)

    if not guest_override:
        _export_container(
            cache,
            DEBIAN_IMAGE,
            "podman-live-guest-builder",
            _install_packages_script(GUEST_PACKAGES, setup_guest=True),
            guest_tar,
        )
    elif not guest_tar.is_file():
        raise RuntimeError(f"guest rootfs override not found: {guest_tar}")

    if not workload_override:
        _export_container(
            cache,
            DEBIAN_IMAGE,
            "podman-live-workload-builder",
            _install_packages_script(WORKLOAD_PACKAGES, setup_guest=False),
            workload_tar,
        )
    elif not workload_tar.is_file():
        raise RuntimeError(f"workload rootfs override not found: {workload_tar}")

    marker = cache / GUEST_ROOTFS_MARKER
    marker.write_text(json.dumps(_stamp_payload(), indent=2) + "\n")
    return guest_tar, workload_tar


def module_paths(kernel_root: Path, kernel_release: str) -> list[tuple[Path, str]]:
    kernel_root = kernel_root.resolve()
    modules: list[tuple[Path, str]] = []
    seen: set[str] = set()
    for name in ("virtio_net", "tun"):
        result = subprocess.run(
            [
                "modprobe",
                "--show-depends",
                "-d",
                str(kernel_root),
                "-S",
                kernel_release,
                name,
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode != 0:
            raise RuntimeError(f"cannot resolve {name} module: {result.stderr.strip()}")
        found = 0
        for line in result.stdout.splitlines():
            parts = line.split()
            if not parts:
                continue
            if parts[0] == "builtin":
                found += 1
                continue
            if len(parts) >= 2 and parts[0] == "insmod":
                source = Path(parts[1]).resolve()
                try:
                    relative = source.relative_to(kernel_root)
                except ValueError as error:
                    raise RuntimeError(
                        f"module {source} is outside kernel root {kernel_root}"
                    ) from error
                guest_relative = relative
                if guest_relative.suffix in (".xz", ".zst"):
                    guest_relative = guest_relative.with_suffix("")
                guest_path = "/" + str(guest_relative)
                found += 1
                if guest_path in seen:
                    continue
                seen.add(guest_path)
                modules.append((source, guest_path))
        if not found:
            raise RuntimeError(f"modprobe returned no {name} module")
    return modules


def build(
    cache: Path,
    kernel_release: str,
    kernel_root: Path,
    nsmount_bin: Path,
    podman_live_bin: Path,
    probe_bin: Path,
    output: Path,
) -> Path:
    guest_tar, workload_tar = ensure_rootfs(cache)
    rootfs = cache / "rootfs"
    if rootfs.exists():
        shutil.rmtree(rootfs)
    rootfs.mkdir(parents=True)

    _run(
        [
            "tar",
            "--no-same-owner",
            "--preserve-permissions",
            "-xf",
            str(guest_tar),
            "-C",
            str(rootfs),
        ]
    )

    bin_dir = rootfs / "usr" / "local" / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    for source, name in (
        (nsmount_bin, "nsmount"),
        (podman_live_bin, "podman-live"),
        (probe_bin, "podman-live-probe"),
    ):
        target = bin_dir / name
        shutil.copy2(source, target)
        target.chmod(0o755)

    workload_target = rootfs / "opt" / "workload-rootfs.tar"
    workload_target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(workload_tar, workload_target)
    workload_target.chmod(0o644)

    for helper in ("newuidmap", "newgidmap"):
        helper_path = rootfs / "usr" / "bin" / helper
        if helper_path.exists():
            helper_path.chmod(0o4755)

    loads: list[str] = []
    for source, guest_path in module_paths(kernel_root, kernel_release):
        target = rootfs / guest_path.lstrip("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.suffix == ".zst":
            with target.open("wb") as out:
                subprocess.run(
                    ["zstd", "-d", "-c", str(source)],
                    stdout=out,
                    check=True,
                )
        elif source.suffix == ".xz":
            with lzma.open(source, "rb") as compressed, target.open("wb") as out:
                shutil.copyfileobj(compressed, out)
        else:
            shutil.copy2(source, target)
        loads.append(f"insmod {guest_path}")

    path_line = "export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
    init_lines = [
        "#!/bin/sh",
        path_line,
        "mount -t proc proc /proc",
        "mount -t sysfs sysfs /sys",
        "mount -t devtmpfs devtmpfs /dev",
        "mount --make-rshared /",
        "mkdir -p /dev/pts /dev/shm /run /sys/fs/cgroup /opt",
        "mount -t devpts devpts /dev/pts",
        "mount -t tmpfs tmpfs /dev/shm",
        "mount -t tmpfs -o mode=1777,size=256m tmpfs /run",
        "mkdir -p /run/user/1000 /run/podman-live-tests /home/tester/work",
        "chmod 700 /run/user/1000",
        "chown 1000:1000 /run/user/1000 /run/podman-live-tests",
        "chown -R 1000:1000 /home/tester",
        "mount -t cgroup2 none /sys/fs/cgroup 2>/dev/null || true",
        *loads,
        "mkdir -p /dev/net",
        "[ -e /dev/net/tun ] || mknod /dev/net/tun c 10 200",
        "chmod 666 /dev/net/tun",
        "ip link set lo up",
        "ip link set eth0 up",
        "ip addr add 10.0.2.15/24 dev eth0",
        "ip route add default via 10.0.2.2",
        "[ -e /etc/hosts ] || printf '127.0.0.1 localhost\\n' > /etc/hosts",
        "[ -e /etc/resolv.conf ] || : > /etc/resolv.conf",
        "[ -e /etc/hostname ] || hostname > /etc/hostname",
        "chmod 644 /etc/hosts /etc/resolv.conf /etc/hostname",
        (
            "setpriv --reuid=1000 --regid=1000 --init-groups "
            "env HOME=/home/tester XDG_RUNTIME_DIR=/run/user/1000 "
            "XDG_CONFIG_HOME=/home/tester/.config "
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin "
            "podman import /opt/workload-rootfs.tar localhost/podman-live-test:latest "
            "> /run/import.log 2>&1 || echo 'workload import failed' > /run/import.failed"
        ),
        ("/usr/local/bin/podman-live-probe serve --listen 0.0.0.0:9090 > /run/probe.log 2>&1 &"),
        "echo 'podman-live guest ready'",
        "while true; do sleep 3600; done",
    ]
    init = rootfs / "init"
    init.write_text("\n".join(init_lines) + "\n")
    init.chmod(0o755)

    output.parent.mkdir(parents=True, exist_ok=True)
    find = subprocess.Popen(
        ["find", ".", "-print"],
        cwd=rootfs,
        stdout=subprocess.PIPE,
    )
    assert find.stdout is not None
    archive = subprocess.Popen(
        ["cpio", "-o", "-H", "newc", "--owner=0:0"],
        cwd=rootfs,
        stdin=find.stdout,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    find.stdout.close()
    assert archive.stdout is not None
    with output.open("wb") as out:
        gzip = subprocess.Popen(
            ["gzip", "-9"],
            stdin=archive.stdout,
            stdout=out,
        )
        archive.stdout.close()
        gzip_rc = gzip.wait()
    find_rc = find.wait()
    archive_rc = archive.wait()
    if find_rc != 0 or archive_rc != 0 or gzip_rc != 0:
        raise RuntimeError(
            f"initramfs build failed: find={find_rc} cpio={archive_rc} gzip={gzip_rc}"
        )
    return output


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cache", required=True, type=Path)
    parser.add_argument("--kernel-release", required=True)
    parser.add_argument("--kernel-root", required=True, type=Path)
    parser.add_argument("--nsmount-bin", required=True, type=Path)
    parser.add_argument("--podman-live-bin", required=True, type=Path)
    parser.add_argument("--probe-bin", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()

    path = build(
        args.cache,
        args.kernel_release,
        args.kernel_root,
        args.nsmount_bin,
        args.podman_live_bin,
        args.probe_bin,
        args.output,
    )
    print(path)


if __name__ == "__main__":
    main()
