# live namespace mounts and ports

A small rootless, unix-only toolkit for adding bind mounts and port forwards to
already-running containers and sandboxes. It does **not** use a daemon, HTTP
API, eBPF/LSM, or SUID helpers.

Workspace crates:

- `nsmount` — library and CLI for live bind mounts into a user/mount namespace
  selected by PID or namespace path. Works with rootless Podman, bubblewrap, and
  other user-namespace sandboxes owned by the current user.
- `podman-live` — Podman-specific CLI: `mount` subcommands use `nsmount`;
  `port` subcommands manage a per-network-namespace `pasta --splice-only`
  sidecar and its dynamic `pesto` forwarding rules.

## Requirements

- Linux with unprivileged user namespaces and the new mount API
  (`open_tree`, `move_mount`, `mount_setattr`).
- Rootless container/sandbox owned by the current UID. Rootful targets and
  firejail are intentionally unsupported in this MVP.
- For `podman-live port`: `podman`, `pasta`, and `pesto` in `PATH`.
- For builds: Rust toolchain and Cargo.

## Build

```sh
cargo build --release --target x86_64-unknown-linux-musl
```

## Shell completions

Both CLIs generate zsh completion scripts on stdout:

```sh
nsmount completion zsh > ~/.zfunc/_nsmount
podman-live completion zsh > ~/.zfunc/_podman-live
```

Ensure `~/.zfunc` is in `fpath` before `compinit`, for example in `~/.zshrc`:

```zsh
fpath=(~/.zfunc $fpath)
autoload -Uz compinit
compinit
```

Regenerate the scripts after upgrading the binaries.

`podman-live` completes running container names and short IDs for container
arguments by querying `podman ps` when completion is requested. This honors
`PODMAN_BIN`; if Podman is unavailable, no container candidates are shown.

`nsmount` completes `--pid` with processes from `/proc` and completes
mount-point arguments for `remount`, `remove`, and `list --prefix` from the live
target namespace. Namespace paths (`--mnt-ns`, `--user-ns`) use normal file
completion. If the target cannot be read, no mount-point candidates are shown.

## `nsmount`

Targets are selected with `--pid <PID>` (the user namespace owning the mount
namespace is derived via `NS_GET_USERNS`) or explicitly with
`--mnt-ns <PATH>` and an optional `--user-ns <PATH>`.

```sh
nsmount add --pid PID /host/dir /sandbox/dir \
    [--ro|--rw] [--noexec|--exec] [--nosuid|--suid] [--nodev|--dev] \
    [--recursive] [--no-mkdir]
nsmount remount --pid PID /sandbox/dir [flags...]
nsmount remove --pid PID /sandbox/dir [--no-lazy]
nsmount list --pid PID [--prefix /data]
```

Behavior:

- Only directories are supported as mount sources in this MVP.
- Missing target directories are created inside the target namespace by default
  (`--no-mkdir` disables this). Symlinks in the target path are rejected.
- Mount flags are changed with `mount_setattr`; unspecified flags in
  `remount` are left unchanged.
- `add` refuses to stack a mount over an existing mount point.
- `remove` uses lazy `MNT_DETACH` by default. Existing open file descriptors keep
  working; new opens through the removed path fail. `--no-lazy` requests a
  regular `umount2`.
- `list` reads live mountinfo for the target process; there is no persisted
  state file. Each entry prints `mount_point` + mount flags followed by
  `root=<path in filesystem> fstype=<type> source=<device/source>`, so a bind
  mount shows the host-side directory in `root`.
- Namespace operations run in a forked single-threaded child process. The
  parent process never calls `setns`.

Bubblewrap example:

```sh
bwrap --unshare-all --die-with-parent --cap-drop ALL \
    --ro-bind /usr /usr --symlink usr/bin /bin \
    --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
    --proc /proc --dev /dev --tmpfs /data \
    /usr/bin/sleep 300 &
pid=$(pgrep -f '^/usr/bin/sleep 300$' | head -1)

nsmount add --pid "$pid" /home/user/project /data/project
nsenter -t "$pid" -U -m --preserve-credentials -- /bin/cat /data/project/README
nsmount remove --pid "$pid" /data/project
```

## `podman-live`

### Mounts

```sh
podman-live mount add CONTAINER /host/dir /container/dir [flags...]
podman-live mount remount CONTAINER /container/dir [flags...]
podman-live mount remove CONTAINER /container/dir [--no-lazy]
podman-live mount list CONTAINER [--prefix /data]
```

The container is resolved with `podman container inspect` and the resulting
PID is passed to `nsmount`. Target directories are created inside the
namespace, so no shell or `podman exec` is needed in the container.

### Ports

```sh
podman-live port add CONTAINER HOST_PORT CONTAINER_PORT \
    [--bind 127.0.0.1] [--proto tcp|udp]
podman-live port remove CONTAINER HOST_PORT \
    [--bind 127.0.0.1] [--proto tcp|udp]
podman-live port list CONTAINER
```

How it works:

- Podman's own default rootless `pasta` process does not expose a control
  socket in current versions, so existing containers cannot be mutated through
  Podman. Instead, on first `port add`, `podman-live` starts a sidecar:
  `pasta --splice-only --netns /proc/<container-pid>/ns/net -c <socket>`,
  running in the user namespace that owns the container network namespace.
- The sidecar only handles loopback splice forwarding and does not create a tap
  device, so it coexists with Podman's own `pasta` instance.
- Rules are added/removed with `pesto -A/-D` against the sidecar control socket.
  Services listening on `0.0.0.0` or `127.0.0.1` inside the container both work.
- The sidecar exits when the container network namespace disappears. The
  control socket and PID file live in a per-user runtime directory:
  `PODMAN_LIVE_RUNTIME_DIR`, else `$XDG_RUNTIME_DIR/podman-live`, else
  `$HOME/.local/state/podman-live`. Stale sockets are cleaned up on the next
  `port add`.
- Host bind address defaults to `127.0.0.1`; use `--bind 0.0.0.0` explicitly to
  expose the port. A host port already in use is rejected before adding a rule.
- Host ports below `ip_unprivileged_port_start` (usually 1024) are rejected for
  non-root callers.

Environment overrides:

- `PODMAN_BIN` — Podman command (default `podman`).
- `PODMAN_LIVE_RUNTIME_DIR` — sidecar socket/PID directory.
- `PODMAN_LIVE_PASTA_BIN` — `pasta` binary (default `pasta`).
- `PODMAN_LIVE_PESTO_BIN` — `pesto` binary (default `pesto`).

## Limitations

- Rootless targets only; rootful containers and firejail are out of scope.
- No daemon and no persistent state. Mounts and port rules disappear when the
  container stops/restarts or the sidecar exits; commands must be re-applied.
- Podman does not know about live mounts or sidecar port rules. They are not
  shown by `podman inspect` / `podman port`.
- Only directories are bind-mounted; file mounts are not implemented.
- `/data`-style default-deny enforcement is not part of this tool: a live mount
  grants access to exactly that mount, but any other paths already visible in
  the sandbox are unchanged.
- Existing open file descriptors are not revoked by mount removal.

## Tests

Unit tests run on the host; end-to-end tests run in a disposable QEMU Debian guest:

```sh
export TMPDIR="$PWD/.tmp"
cargo test --workspace
PODMAN_LIVE_E2E=1 uv run --project tests pytest -q -s tests
uv run --project tests ruff check tests
uv run --project tests ruff format --check tests
```

The E2E suite builds static binaries, downloads a pinned Debian cloud kernel, prepares a cached
pinned Debian `sid` guest rootfs with `apt-get install` from a timestamped `snapshot.debian.org`
archive (`podman`, `bubblewrap`, `passt`, `util-linux`, `uidmap`, and helpers), boots QEMU with
the pinned kernel, and runs `bwrap`, `nsmount`, `podman-live`, and rootless Podman inside the
guest. Host requirements are `qemu-system-x86_64`, `cpio`, `gzip`, `zstd`, `depmod`, `modprobe`,
`tar`, a Rust musl target, `uv`, and host rootless Podman plus network access for the first
kernel/rootfs cache build. Everything temp-related stays under `.tmp/`.

See `tests/README.md` for environment overrides and guest details.
