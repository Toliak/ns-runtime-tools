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


def test_podman_mount_lifecycle(env: E2EEnvironment) -> None:
    src, src2 = _prepare_sources(env)
    container = env.run_container(
        "mount",
        "mkdir -p /data; ln -s /etc /data/link; sleep 300",
    )
    time.sleep(0.2)

    env.podman_live("mount", "add", container, src, "/data/project")
    assert (
        env.podman_exec(container, "sh", "-c", "cat /data/project/file.txt").stdout
        == "hello-live\n"
    )
    result = env.podman_exec(
        container,
        "sh",
        "-c",
        "echo from-podman > /data/project/out.txt && /data/project/run.sh",
    )
    assert result.stdout.strip() == "exec-ok"
    assert env.guest.read(f"{src}/out.txt") == "from-podman\n"
    listed = env.podman_live("mount", "list", container, "--prefix", "/data")
    assert any(
        line.startswith(f"/data/project rw root={src} fstype=") and " source=" in line
        for line in listed.stdout.splitlines()
    ), listed.stdout

    assert (
        env.podman_live("mount", "add", container, src2, "/data/project", check=False).exit_code
        != 0
    )
    assert (
        env.podman_live("mount", "add", container, src, "/data/link/proj", check=False).exit_code
        != 0
    )

    env.podman_live("mount", "remount", container, "/data/project", "--ro", "--noexec")
    assert (
        env.podman_exec(container, "sh", "-c", "echo x > /data/project/x", check=False).exit_code
        != 0
    )
    assert (
        env.podman_exec(container, "sh", "-c", "/data/project/run.sh", check=False).exit_code != 0
    )
    env.podman_live("mount", "remove", container, "/data/project")
    assert (
        env.podman_exec(container, "sh", "-c", "cat /data/project/file.txt", check=False).exit_code
        != 0
    )
