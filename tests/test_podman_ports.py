from __future__ import annotations

import time

import pytest

from helpers import E2EEnvironment

pytestmark = pytest.mark.e2e


def _start_services(env: E2EEnvironment) -> str:
    container = env.run_container(
        "ports",
        "socat TCP4-LISTEN:18091,reuseaddr,fork EXEC:'/bin/echo reply' >/dev/null 2>&1 & "
        "socat UDP4-LISTEN:18092,reuseaddr,fork EXEC:'/bin/echo ureply' >/dev/null 2>&1 & "
        "sleep 300",
    )
    time.sleep(0.5)
    return container


def test_tcp_port_lifecycle(env: E2EEnvironment) -> None:
    container = _start_services(env)
    env.podman_live("port", "add", container, "19101", "18091")
    listed = env.podman_live("port", "list", container)
    assert listed.stdout.strip() == "tcp 127.0.0.1:19101 -> 18091"
    env.guest.tcp_expect(19101, "reply")
    env.podman_live("port", "remove", container, "19101")
    env.guest.tcp_refuse(19101)


def test_udp_port_lifecycle(env: E2EEnvironment) -> None:
    container = _start_services(env)
    env.podman_live("port", "add", container, "--proto", "udp", "19102", "18092")
    listed = env.podman_live("port", "list", container)
    assert listed.stdout.strip() == "udp 127.0.0.1:19102 -> 18092"
    env.guest.udp_expect(19102, "ureply")
    env.podman_live("port", "remove", container, "--proto", "udp", "19102")


def test_explicit_bind_address(env: E2EEnvironment) -> None:
    container = _start_services(env)
    env.podman_live("port", "add", container, "--bind", "0.0.0.0", "19103", "18091")
    listed = env.podman_live("port", "list", container)
    assert listed.stdout.strip() == "tcp 0.0.0.0:19103 -> 18091"
    env.guest.tcp_expect(19103, "reply")
    env.podman_live("port", "remove", container, "--bind", "0.0.0.0", "19103")


def test_privileged_host_port_rejected(env: E2EEnvironment) -> None:
    container = _start_services(env)
    assert env.podman_live("port", "add", container, "80", "18091", check=False).exit_code != 0


def test_conflicting_host_port_rejected(env: E2EEnvironment) -> None:
    container = _start_services(env)
    listener = env.spawn(
        ["socat", "TCP4-LISTEN:19104,reuseaddr,fork", "EXEC:/bin/cat"],
        name="listener",
    )
    time.sleep(0.3)
    try:
        assert (
            env.podman_live("port", "add", container, "19104", "18091", check=False).exit_code != 0
        )
    finally:
        env.guest.kill(listener, 15, group=True)
        env.wait_gone(listener)
