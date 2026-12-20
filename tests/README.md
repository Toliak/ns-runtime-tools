# Tests

Black-box end-to-end tests for `nsmount` and `podman-live`, written in Python and driven by
pytest from the host. The suite boots a disposable QEMU guest with the host kernel and runs the
static `nsmount`/`podman-live` binaries, bubblewrap, and rootless Podman inside the guest.

The guest runs a Debian userland whose tool packages are installed with `apt-get` during cache
preparation. A small static Rust probe agent on the guest provides command execution as the
unprivileged test user, process cleanup, fixture file operations, and socket assertions.

## Requirements

- Linux host with `/boot/vmlinuz-linux` or a kernel set via `PODMAN_LIVE_VM_KERNEL`
- `qemu-system-x86_64` (KVM is used when available, otherwise TCG)
- `cpio`, `gzip`, `zstd`, `modprobe`, `tar`, Rust with `x86_64-unknown-linux-musl`, and `uv`
- Host rootless `podman` and network access on the first cache build to pull Debian and install
  guest packages
- No host `bwrap`, `pasta`, or `pesto` is required; those run inside the guest

All temporary artifacts, including the Debian guest rootfs cache, workload image, initramfs, QEMU
logs, and Cargo temporary files, stay under `.tmp/` in the repository. Override the cache location
with `PODMAN_LIVE_TEST_CACHE`.

## Run

```sh
export TMPDIR="$PWD/.tmp"
PODMAN_LIVE_E2E=1 uv run --project tests pytest -q -s tests
uv run --project tests ruff check tests
uv run --project tests ruff format --check tests
```

Without `PODMAN_LIVE_E2E=1`, the suite is collected but skipped.

Useful overrides:

- `PODMAN_LIVE_VM_KERNEL`: kernel image to boot (default `/boot/vmlinuz-linux`)
- `PODMAN_LIVE_VM_KERNEL_RELEASE`: module release to copy into the initramfs (defaults to the host uname release)
- `PODMAN_LIVE_VM_READY_TIMEOUT`: seconds to wait for the guest probe (default `180`)
- `PODMAN_LIVE_TEST_CACHE`: cache/run directory (default `.tmp/podman-live-tests`)
- `PODMAN_LIVE_DEBIAN_IMAGE`: Debian image for the guest builder (default `debian:sid`)
- `PODMAN_LIVE_GUEST_ROOTFS`: prebuilt guest rootfs tar, skipping the host Podman builder
- `PODMAN_LIVE_WORKLOAD_ROOTFS`: prebuilt workload container rootfs tar
- `NSMOUNT_BIN`, `PODMAN_LIVE_BIN`, `PODMAN_LIVE_PROBE_BIN`: prebuilt static binaries

`debian:sid` is required because its `passt` package ships both `pasta` and `pesto`.

## Guest layout

The guest rootfs is built with `apt-get install --no-install-recommends` of `podman`,
`bubblewrap`, `passt`, `util-linux`, `uidmap`, `iproute2`, `kmod`, `socat`, `passwd`, `netavark`,
and `aardvark-dns`, plus an unprivileged `tester` user with subuid/subgid mappings. A minimal
Debian `socat` rootfs is imported into guest Podman as the workload image.

The initramfs uses the host kernel modules for `e1000` and `tun`, mounts proc/sys/devtmpfs/cgroup
v2, creates `/dev/net/tun`, brings up QEMU user networking, imports the workload image, and starts
`podman-live-probe serve --listen 0.0.0.0:9090`.

QEMU forwards a random host loopback port to guest port 9090. All test operations are sent to the
probe and run inside the guest as `tester`; the root probe process only performs administration
such as starting processes, cleaning up, and checking sockets.

Tests cover:

- bwrap: add/read/write/list, stack rejection, remount ro/noexec and back, `--mnt-ns`
  add/list/remove, `--no-mkdir`, lazy remove open-fd semantics
- rootless Podman mounts: add/read/write/exec/list, stack rejection, target symlink rejection,
  remount ro/noexec, remove
- rootless Podman ports: TCP and UDP add/list/connect/remove, explicit `--bind 0.0.0.0`,
  privileged host port rejection, conflicting host port rejection
