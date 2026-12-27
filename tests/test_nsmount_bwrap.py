from __future__ import annotations

import time

import pytest

from helpers import E2EEnvironment

pytestmark = pytest.mark.e2e


def _prepare_sources(env: E2EEnvironment) -> tuple[str, str]:
    src = f"{env.work}/src"
    src2 = f"{env.work}/src2"
    env.guest.mkdirp(src)
    env.guest.mkdirp(src2)
    env.guest.writefile(f"{src}/file.txt", "hello-live\n")
    env.guest.writefile(f"{src}/run.sh", "#!/bin/sh\necho exec-ok\n", mode=0o755)
    env.guest.writefile(f"{src2}/file.txt", "second-live\n")
    return src, src2


def _has_line(result_stdout: str, prefix: str) -> bool:
    return any(line.startswith(prefix) for line in result_stdout.splitlines())


def test_bwrap_mount_lifecycle(env: E2EEnvironment) -> None:
    src, src2 = _prepare_sources(env)
    pid = env.start_bwrap()

    env.nsmount("add", "--pid", str(pid), src, "/data/project")
    assert env.in_bwrap(pid, "/bin/cat", "/data/project/file.txt").stdout == "hello-live\n"
    env.in_bwrap(pid, "/bin/sh", "-c", "echo from-bwrap > /data/project/out.txt")
    assert env.guest.read(f"{src}/out.txt") == "from-bwrap\n"
    listed = env.nsmount("list", "--pid", str(pid), "--prefix", "/data")
    assert _has_line(listed.stdout, f"/data/project rw root={src} fstype="), listed.stdout
    assert " source=" in listed.stdout

    stack = env.nsmount("add", "--pid", str(pid), src2, "/data/project", check=False)
    assert stack.exit_code != 0, "nsmount stacked a mount over an existing mountpoint"

    env.nsmount("remount", "--pid", str(pid), "/data/project", "--ro", "--noexec")
    listed = env.nsmount("list", "--pid", str(pid), "--prefix", "/data")
    assert _has_line(listed.stdout, "/data/project ro,noexec"), listed.stdout
    assert (
        env.in_bwrap(pid, "/bin/sh", "-c", "echo x > /data/project/x", check=False).exit_code != 0
    )
    assert env.in_bwrap(pid, "/data/project/run.sh", check=False).exit_code != 0
    env.nsmount("remount", "--pid", str(pid), "/data/project", "--rw", "--exec")
    result = env.in_bwrap(
        pid, "/bin/sh", "-c", "echo again > /data/project/x && /data/project/run.sh"
    )
    assert result.stdout.strip() == "exec-ok"

    env.nsmount("add", "--pid", str(pid), src, "/data/nsproj")
    listed = env.nsmount("list", "--mnt-ns", f"/proc/{pid}/ns/mnt", "--prefix", "/data")
    assert _has_line(listed.stdout, "/data/nsproj rw"), listed.stdout
    env.nsmount("remove", "--mnt-ns", f"/proc/{pid}/ns/mnt", "/data/nsproj")
    assert env.in_bwrap(pid, "/bin/cat", "/data/nsproj/file.txt", check=False).exit_code != 0

    assert (
        env.in_bwrap(pid, "/bin/sh", "-c", "test ! -e /data/missing", check=False).exit_code == 0
    ), env.in_bwrap(pid, "/bin/ls", "-la", "/data").stdout
    missing = env.nsmount(
        "add", "--pid", str(pid), src, "/data/missing/proj", "--no-mkdir", check=False
    )
    assert missing.exit_code != 0, "add --no-mkdir created a missing path"


def test_bwrap_lazy_remove_keeps_open_fd(env: E2EEnvironment) -> None:
    src, _ = _prepare_sources(env)
    pid = env.start_bwrap()
    env.nsmount("add", "--pid", str(pid), src, "/data/project")

    seen = f"{env.work}/seen-bwrap"
    holder = env.spawn(
        [
            "nsenter",
            "-t",
            str(pid),
            "-U",
            "-m",
            "--preserve-credentials",
            "--",
            "/bin/sh",
            "-c",
            "exec 3< /data/project/file.txt; sleep 1; cat <&3",
        ],
        name="holder",
        stdout=seen,
    )
    time.sleep(0.3)
    env.nsmount("remove", "--pid", str(pid), "/data/project")
    assert env.in_bwrap(pid, "/bin/cat", "/data/project/file.txt", check=False).exit_code != 0
    env.wait_gone(holder)
    assert env.guest.read(seen) == "hello-live\n"
