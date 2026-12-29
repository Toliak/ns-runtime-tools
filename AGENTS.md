# AGENTS

## Project

`live namespace mounts and ports` is a standalone rootless, unix-only toolkit
for mutating already-running containers and sandboxes without a daemon, HTTP
API, eBPF/LSM, or SUID helpers.

Two user-facing binaries:

- `nsmount` — generic live bind mounts into a namespace selected by PID or
  namespace path. Works with rootless Podman, bubblewrap, and other user-namespace
  sandboxes owned by the current user.
- `podman-live` — Podman-specific CLI. `mount` subcommands wrap `nsmount`; `port`
  subcommands manage a per-network-namespace `pasta --splice-only` sidecar and
  dynamic `pesto` forwarding rules.

## Stack

- Rust, edition 2024, Cargo workspace.
- Linux only; relies on unprivileged user namespaces and the new mount API
  (`open_tree`, `move_mount`, `mount_setattr`, `openat2`/`openat`).
- Rootless by default and **never setuid**.
- CLI only. No daemon, no HTTP API, no state database in the current MVP.
- External runtime tools used by `podman-live`: `podman`, `pasta`, `pesto`.
- No eBPF, LSM, Aya, Tokio, or production C code.
- Tests: Python/pytest/uv/ruff host suite driving a disposable QEMU Debian guest;
  a standalone static Rust probe (`tests/probe`) handles guest-side commands.

## Layout

- `Cargo.toml`: workspace with `crates/nsmount` and `crates/podman-live`.
- `crates/nsmount/src/lib.rs`: public exports and `Error`.
- `crates/nsmount/src/sys.rs`: raw syscall wrappers and mount constants.
- `crates/nsmount/src/mount.rs`: target resolution, fork worker, mount
  add/remount/remove/list, path normalization, mountinfo parsing, unit tests.
- `crates/nsmount/src/bin/nsmount.rs`: generic CLI.
- `crates/podman-live/src/main.rs`: CLI dispatch for `mount` and `port`.
- `crates/podman-live/src/podman.rs`: container inspection via
  `podman container inspect`.
- `crates/podman-live/src/mount.rs`: Podman mount commands using `nsmount`.
- `crates/podman-live/src/ports/mod.rs`: port CLI and validation.
- `crates/podman-live/src/ports/sidecar.rs`: per-netns sidecar lifecycle,
  runtime dir, stale-socket cleanup, userns entry.
- `crates/podman-live/src/ports/pesto.rs`: `pesto` add/delete/show wrapper and
  rule parsing.
- `tests/pyproject.toml`, `tests/uv.lock`: pytest/ruff environment.
- `tests/conftest.py`: QEMU lifecycle, binary builds, guest fixtures.
- `tests/helpers.py`: probe protocol client, guest helpers, per-test environment
  and cleanup.
- `tests/vm/artifacts.py`: pinned Debian cloud kernel download, checksum, and extraction.
- `tests/vm/build_initramfs.py`: Debian guest/workload rootfs cache builder and
  initramfs construction.
- `tests/probe/`: standalone static Rust guest agent.
- `tests/test_nsmount_bwrap.py`, `tests/test_podman_mounts.py`,
  `tests/test_podman_ports.py`: black-box QEMU e2e tests.
- `tests/README.md`: test requirements, overrides, guest layout.
- `README.md`: usage, environment variables, limitations.
- `DETAILS.md`: design rationale, spike findings, implementation details.
- `.tmp/`: all host temporary files, test caches, guest rootfs, initramfs, and
  QEMU logs; **never use `/tmp`**.

## Build and run

All commands below run from the repository root. Set `TMPDIR="$PWD/.tmp"` for
Cargo, Podman, and tests so host artifacts stay out of `/tmp`.

```sh
export TMPDIR="$PWD/.tmp"
cargo build --workspace
cargo build --release --target x86_64-unknown-linux-musl
```

Generic mounts:

```sh
./target/debug/nsmount add --pid PID /host/dir /container/dir \
    [--ro|--rw] [--noexec|--exec] [--nosuid|--suid] [--nodev|--dev] \
    [--recursive] [--no-mkdir]
./target/debug/nsmount remount --pid PID /container/dir [flags...]
./target/debug/nsmount remove --pid PID /container/dir [--no-lazy]
./target/debug/nsmount list --pid PID [--prefix /data]
```

`--mnt-ns PATH` (and optional `--user-ns PATH`) can be used instead of `--pid`.

Podman mounts and ports:

```sh
./target/debug/podman-live mount add CONTAINER /host/dir /container/dir [flags...]
./target/debug/podman-live mount remount CONTAINER /container/dir [flags...]
./target/debug/podman-live mount remove CONTAINER /container/dir [--no-lazy]
./target/debug/podman-live mount list CONTAINER [--prefix /data]

./target/debug/podman-live port add CONTAINER HOST_PORT CONTAINER_PORT \
    [--bind 127.0.0.1] [--proto tcp|udp]
./target/debug/podman-live port remove CONTAINER HOST_PORT \
    [--bind 127.0.0.1] [--proto tcp|udp]
./target/debug/podman-live port list CONTAINER
```

Environment overrides:

- `PODMAN_BIN` (default `podman`)
- `PODMAN_LIVE_RUNTIME_DIR` (else `$XDG_RUNTIME_DIR/podman-live`, else
  `$HOME/.local/state/podman-live`)
- `PODMAN_LIVE_PASTA_BIN` (default `pasta`)
- `PODMAN_LIVE_PESTO_BIN` (default `pesto`)

## Core behavior and invariants

- Rootless targets only: the target mount/net namespace must be owned by a user
  namespace of the current uid (or the caller is root). Rootful containers and
  firejail are intentionally unsupported.
- For a PID target, the user namespace to enter is derived from the **owning
  user namespace of the mount namespace** via `NS_GET_USERNS`, not from
  `/proc/PID/ns/user`. This is required for bubblewrap, where the process may
  switch to a nested user namespace after creating its mount namespace.
- All namespace-mutating operations run in a forked, single-threaded child. The
  parent never calls `setns`. The child uses raw syscalls and `_exit`; no Rust
  allocation or destructors run in the child after fork.
- Mount add sequence: `setns(userns)` (when needed) -> `unshare(CLONE_NEWNS)` ->
  `open_tree(src, OPEN_TREE_CLONE)` in a temporary mount namespace with the host
  view -> `setns(target mntns)` -> create/open target directory -> `move_mount`
  -> apply flags with `mount_setattr`.
- Source must be an existing canonicalized directory. File mounts are not
  implemented.
- Target path must be absolute, must not contain `..`; symlink components are
  rejected. Missing target directories are created inside the target namespace
  by default; `--no-mkdir` disables this.
- `add` checks target mountinfo and refuses to stack over an existing mountpoint.
- Flags: `ro/rw`, `noexec/exec`, `nosuid/suid`, `nodev/dev`, `--recursive`.
  `remount` applies partial flag changes; unspecified flags are preserved.
- `remove` defaults to lazy `MNT_DETACH`; `--no-lazy` uses regular `umount2`.
  Existing open fds keep working; new opens fail.
- `list` reads live `/proc/<pid>/mountinfo`; no persistent state. Entries
  print mount point + flags plus `root=`, `fstype=`, and `source=`; for bind
  mounts `root` is the host-side path within the source filesystem. For
  `--mnt-ns` without a PID, it scans `/proc/*/ns/mnt` for a matching identity.
- Podman live ports use a sidecar `pasta --splice-only` process, not Podman's
  own pasta (current Podman rootless pasta has no `-c` control socket). The
  sidecar is per target network namespace (keyed by netns `st_dev`/`st_ino`) and
  runs in the user namespace that owns the target netns.
- Sidecar args: `--splice-only --netns /proc/<pid>/ns/net -c <socket> -t none
  -u none -T none -U none --quiet -P <pidfile>`. Rules are added/removed with
  `pesto -A/-D`; `port list` parses `pesto -s`.
- Port defaults: TCP, bind `127.0.0.1`; UDP via `--proto udp`; explicit
  `--bind 0.0.0.0` exposes on all host interfaces. Host port must be free and
  >= `ip_unprivileged_port_start` for non-root callers.
- Nothing persists across container restart/recreate, sidecar exit, or sidecar
  runtime-dir cleanup; commands must be re-run. Podman does not know about live
  mounts or sidecar rules and will not show them in `inspect`/`port`.
- A live mount or port grants access only through that path/port; it is not a
  default-deny policy for other paths already visible in the sandbox.
- Sidecar runtime dir, socket files, and pidfiles live under the configured
  runtime dir. Host-side test state lives under `.tmp/`; guest-side test state
  lives under `/run/podman-live-tests` and `/home/tester/work`. Code must not
  hardcode `/tmp`.

## Verification

```sh
export TMPDIR="$PWD/.tmp"
cargo test --workspace
PODMAN_LIVE_E2E=1 uv run --project tests pytest -q -s tests
uv run --project tests ruff check tests
uv run --project tests ruff format --check tests
cargo build --release --target x86_64-unknown-linux-musl
```

The pytest suite is opt-in with `PODMAN_LIVE_E2E=1`. It builds static binaries,
downloads a pinned Debian cloud kernel, constructs a cached pinned `debian:sid`
guest rootfs using host rootless Podman and `apt-get install` from a timestamped
`snapshot.debian.org` archive (`podman`, `bubblewrap`, `passt`, `util-linux`,
`uidmap`, and helpers), boots QEMU with the pinned kernel, and executes all
tested operations as an unprivileged user inside the guest. Host requirements
include `qemu-system-x86_64`, `cpio`, `gzip`, `zstd`, `depmod`, `modprobe`, `tar`,
a Rust musl target, `uv`, and network access for the first kernel/rootfs build.
Cache and QEMU state stay under `.tmp/podman-live-tests/`. See `tests/README.md`.

## Do not

- Do not add a daemon, HTTP API, or persistent state unless explicitly requested.
- Do not add SUID, setuid installation, or rootful/firejail support as part of
  the current rootless MVP.
- Do not reintroduce eBPF/LSM into this project; it is intentionally a plain
  namespace/forwarder tool.
- Do not require a wrapper or special start options for already-running
  rootless Podman containers; sidecar pasta exists specifically to avoid that.
- Do not use `pesto`'s table-replacement mode (`-C`/replace specifiers) for live
  rules; use additive `-A` and exact `-D` so Podman/other rules are not wiped.
- Do not use `/tmp` or `/var/tmp` for temporary/test artifacts; use `.tmp/`.
- Do not follow symlinks or `..` in target mount paths, and do not stack a mount
  silently over an existing mountpoint.
- Do not rely on `/proc/<pid>/ns/user` as the namespace to enter for a mount
  target; use the owning user namespace of the mount namespace.
- Do not run the e2e tool operations on the host instead of inside the QEMU
  guest, and do not use host `bwrap`/`pasta`/`pesto` as test dependencies.
- Do not commit changes unless explicitly asked.
