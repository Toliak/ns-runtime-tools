# DETAILS

## 1. Goal

Mutate a running rootless container/sandbox at runtime without restarting it:

- attach host directories into the target mount namespace as live bind mounts
  with selectable `rw/ro`, `exec/noexec`, `suid/nosuid`, `dev/nodev` flags,
  later remount or remove them;
- forward new host TCP/UDP ports to services inside a running rootless Podman
  container, later remove/list them.

This project intentionally does **not** use eBPF/LSM, a long-running daemon,
HTTP API, SUID helpers, or a container wrapper requirement. It is unix-only and
rootless-first.

## 2. Why this is possible

### 2.1 Mount namespaces and user namespaces

Podman and bubblewrap normally create container/sandbox namespaces under a user
namespace owned by the calling uid. An unprivileged process of that uid can:

1. `setns(CLONE_NEWUSER)` into the user namespace that owns the target mount
   namespace; this grants capabilities inside that user namespace only;
2. `unshare(CLONE_NEWNS)` to get a temporary mount namespace containing the host
   mount view, where the source path can be cloned;
3. `open_tree(src, OPEN_TREE_CLONE)` to create a detached clone of the host
   source mount;
4. `setns(CLONE_NEWNS)` into the target mount namespace;
5. `move_mount(...)` the detached clone onto a target path inside the target
   namespace;
6. `mount_setattr(...)` to set bind mount attributes, and `umount2(...)` to
   remove.

No host root (initial user namespace capabilities) is required.

### 2.2 Critical discovery: owning user namespace of the mount namespace

The user namespace to enter for mount operations is not always
`/proc/<pid>/ns/user`. Bubblewrap creates its mount namespace in an outer user
namespace and then starts the sandbox process in a nested user namespace (in
observed runs, the process userns differed from the mount namespace owner).
Entering the process's current user namespace gives no capabilities in the
parent user namespace that owns the mount namespace, so `setns` to the target
mount namespace fails with `EPERM`.

The implementation therefore opens `/proc/<pid>/ns/mnt` and uses
`ioctl(fd, NS_GET_USERNS)` to fetch the user namespace that owns the mount
namespace. For rootless Podman this matches the container user namespace; for
bwrap it finds the correct outer namespace. `nsenter -U -m` against bwrap was
also observed to fail for the same reason (plus util-linux `setgroups` noise),
which is why the tool does not shell out to `nsenter` for mounts.

### 2.3 Why `open_tree`/`move_mount` are required

A direct `mount --bind` from a host path while inside the target mount namespace
fails (`EINVAL`) because the source mount belongs to the host mount namespace,
not the target one. Binding through a magic link (`/proc/self/fd/N`,
`/proc/<pid>/root/...`) was also tested and fails for the same foreign-mount
reason. The source must be cloned in a mount namespace where it is present
(`unshare` copy of the host mount tree), producing a detached mount via
`open_tree(OPEN_TREE_CLONE)`, which is then attached with `move_mount`.

This is also why pure bash + `nsenter`/`mount` cannot attach an arbitrary host
directory to a rootless container: `mount(8)` has no CLI for detached
`open_tree`/`move_mount`, and a bash+python3-ctypes wrapper would be possible
but was not chosen; the project is Rust.

### 2.4 Why a sidecar `pasta --splice-only` for ports

Observed on the target host (Podman 6.0.2, rootless default network, pasta
2026_07_28):

```text
/usr/bin/pasta --config-net --dns-forward 169.254.1.1 \
  -t none -u none -T none -U none --no-map-gw --quiet \
  --netns /.../storage-run-1002/netns/netns-... \
  --map-guest-addr 169.254.1.2
```

Podman's rootless pasta process is started **without `-c/--conf-path`**, so it
has no pesto control socket. `pesto` cannot mutate it. A container created
without `-p` also has `-t none -u none`, so host-to-container traffic is not
forwarded by default. Although Podman 6 contains internal pesto code paths,
they are not available for already-running containers in this configuration,
and requiring a wrapper/special startup options was rejected.

A second `pasta --splice-only` process per target network namespace works:

- it is started in the user namespace owning the target netns (same model as
  Podman's own pasta: enter userns, stay in host network namespace, attach to
  target netns);
- `--splice-only` creates no tap device and only forwards loopback traffic
  between host and target netns, so it coexists with Podman's existing pasta;
- a control socket `-c` is created; `pesto -A/-D/-s` adds, removes, and lists
  forwarding rules dynamically;
- services inside the container listening on `0.0.0.0`, `::`, or `127.0.0.1`
  were verified to work through the sidecar;
- TCP and UDP forwarding were verified;
- the sidecar terminates when the target netns/pid disappears (observed by
  removing the container); its socket/pidfiles can remain as stale files and
  are cleaned up on the next `port add`.

The sidecar command used is:

```text
pasta --splice-only --netns /proc/<pid>/ns/net -c <socket> \
  -t none -u none -T none -U none --quiet -P <pidfile>
```

`-T none -U none` disables outbound auto-scan rules; `-t none -u none` starts
with empty inbound tables so only explicitly added rules exist.

## 3. Repository layout

```text
.
  Cargo.toml
  README.md
  DETAILS.md
  AGENTS.md
  crates/
    nsmount/
      Cargo.toml
      src/lib.rs
      src/sys.rs
      src/mount.rs
      src/bin/nsmount.rs
    podman-live/
      Cargo.toml
      src/main.rs
      src/podman.rs
      src/mount.rs
      src/ports/mod.rs
      src/ports/pesto.rs
      src/ports/sidecar.rs
  tests/
    pyproject.toml
    uv.lock
    README.md
    conftest.py
    helpers.py
    vm/artifacts.py
    vm/build_initramfs.py
    probe/Cargo.toml
    probe/Cargo.lock
    probe/src/main.rs
    test_nsmount_bwrap.py
    test_podman_mounts.py
    test_podman_ports.py
  .tmp/                       # all host temporary/test state; never /tmp
```

Cargo runtime dependencies: `anyhow`, `clap` (derive), `libc`, `serde`,
`serde_json`, `thiserror`. No async runtime, no Aya, no production C build step.
The test-only probe adds `serde`/`serde_json` and is built as a static musl
binary.

## 4. `nsmount` implementation

### 4.1 Target resolution

Public target:

```rust
pub enum Target {
    Pid(u32),
    MountNamespace {
        mnt_ns: PathBuf,
        user_ns: Option<PathBuf>,
    },
}
```

- `Target::Pid(pid)`: open `/proc/<pid>/ns/mnt`; derive owning userns via
  `NS_GET_USERNS`.
- `Target::MountNamespace`: open given mntns path; use explicit `user_ns` if
  supplied, otherwise derive owning userns via `NS_GET_USERNS`.
- Compare target userns dev/ino with `/proc/self/ns/user`. If different, the
  worker enters it with `setns`. If the same and caller euid is nonzero, return
  an unsupported error for rootful/firejail-style targets; if root, skip
  userns entry (rootful behavior is not part of the supported MVP).
- All ns fds are opened in the parent before forking.

### 4.2 Fork worker

`run_worker` creates a pipe, forks, and runs the operation closure in the child.
The child only calls raw libc/syscalls and `_exit(0)`; it writes
`[step_code, errno]` to the pipe. The parent waits/reads and maps step+errno
into `Error::Worker { operation, step, source }`. The parent never calls `setns`.

Step codes distinguish errors in: enter user namespace, unshare mount namespace,
`open_tree`, enter mount namespace, target path resolution, `move_mount`,
`mount_setattr`, `umount2`.

### 4.3 Mount add

Parent-side validation:

- canonicalize source; require it to be a directory (MVP supports directories
  only);
- normalize target path: must be absolute; skip repeated `/` and `.`; reject
  `..`; reject NUL;
- check target mountinfo and reject if the exact target path is already a mount
  point;
- open target namespace fds.

Child-side:

1. `setns(userns, CLONE_NEWUSER)` if needed;
2. `unshare(CLONE_NEWNS)` — temporary namespace with host mount view and owned by
   the target userns;
3. `open_tree(AT_FDCWD, src, OPEN_TREE_CLONE | OPEN_TREE_CLOEXEC | optional
   AT_RECURSIVE)`;
4. `setns(mntns, CLONE_NEWNS)` — kernel resets root/cwd to target mntns root;
5. walk target components from `/` with `openat(O_PATH|O_DIRECTORY|O_NOFOLLOW)`
   and `fstat` directory check; on `ENOENT` create with `mkdirat(0755)` when
   `--mkdir` is enabled (default), then reopen; symlinks/non-directories fail;
6. `move_mount(tree_fd, "", target_fd, "", MOVE_MOUNT_F_EMPTY_PATH |
   MOVE_MOUNT_T_EMPTY_PATH)`; fallback to target path string with
   `MOVE_MOUNT_F_EMPTY_PATH` if a kernel rejects the fd target form;
7. if flags were requested, reopen the now-covered target and apply
   `mount_setattr(fd, "", AT_EMPTY_PATH [| AT_RECURSIVE], attr)`.

`MountOptions` maps `read_only/noexec/nosuid/nodev: Option<bool>` to
`attr_set`/`attr_clr` bits (`MOUNT_ATTR_RDONLY`, `MOUNT_ATTR_NOEXEC`,
`MOUNT_ATTR_NOSUID`, `MOUNT_ATTR_NODEV`). `None` means leave unchanged.

### 4.4 Remount / remove / list

- `remount`: validate non-empty flag change; child enters userns + unshare temp
  mntns + target mntns, opens target (no mkdir, no symlinks), calls
  `mount_setattr` with partial set/clear.
- `remove`: child enters namespaces, validates target path is a directory
  component chain, then `umount2(target_path, MNT_DETACH)` by default or flags 0
  with `--no-lazy`. Existing fds survive lazy detach; new opens fail.
- `list`: reads `/proc/<pid>/mountinfo`, parses mount point, root, mount
  options, fstype, source (octal escapes decoded for path fields); filters by
  component-aware prefix. For `--mnt-ns` without PID, scans
  `/proc/[0-9]*/ns/mnt` for matching dev/ino. Returns sorted entries; CLI
  prints `path flags root=<root> fstype=<fstype> source=<source>`. For bind
  mounts, `root` is the host-side source path within the filesystem, while
  `source` is the underlying filesystem device/source.

### 4.5 Known limits

- Directories only; no file bind mounts.
- No idmapped mount / custom uid-mapping support in MVP; rootless default
  mapping works, non-default mappings may make source files appear as `nobody`
  or unwritable per normal POSIX/userns rules.
- No persistent state and no automatic reconcile.
- Target dirs created by `--mkdir` are not removed after mount removal.
- Stacking check is best-effort/racy against concurrent namespace changes.
- `umount2` takes a path, not an fd; path components are validated no-symlink
  immediately before the call, but a concurrent container rootfs writer could
  race, unlike the fd-based mount attach path.

## 5. `podman-live` implementation

### 5.1 Container lookup

`podman_live::podman::inspect_container` runs:

```text
<PODMAN_BIN> container inspect <reference>
```

parses the JSON array, checks `.State.Running`, reads `.State.Pid`, rejects
non-running/zero pid. No Podman library/API dependency; only CLI.

Mount subcommands resolve the container PID and call `nsmount` with
`Target::Pid(pid)`. Podman does not know about the mount.

### 5.2 Port sidecar lifecycle

Runtime directory precedence:

1. `PODMAN_LIVE_RUNTIME_DIR`
2. `$XDG_RUNTIME_DIR/podman-live`
3. `$HOME/.local/state/podman-live`
4. error if none; never `/tmp`

Directory is created with mode `0700`. Socket/pidfile names are keyed by target
netns `st_dev`/`st_ino`:

```text
netns-<devhex>-<inohex>.sock
netns-<devhex>-<inohex>.sock.pid
```

`ensure_sidecar`:

- open `/proc/<pid>/ns/net`; `NS_GET_USERNS` to get the owning userns and
  `fstat` dev/ino;
- reject same-userns non-root targets;
- if socket connectable, reuse;
- if socket exists but not connectable: inspect pidfile, verify `/proc/<pid>/cmdline`
  contains the socket path, SIGTERM stale sidecar, remove socket/pidfile;
- clean other stale `*.sock` files in the runtime dir if not connectable and
  no live matching sidecar process;
- spawn `pasta` with `Stdio::null` and `pre_exec` doing
  `setns(userns, CLONE_NEWUSER)` when needed; pasta daemonizes and writes
  pidfile; wait up to 2s for socket connectability.

`existing_sidecar` for `list`/`remove` does not spawn a new sidecar; returns
none if socket is not connectable.

### 5.3 Pesto rules

CLI validation:

- container port nonzero;
- host port nonzero and `>= ip_unprivileged_port_start` for non-root
  (read from `/proc/sys/net/ipv4/ip_unprivileged_port_start`, default 1024);
- host address/port free preflight: bind a temporary `TcpListener` or
  `UdpSocket` to `(bind, host_port)` and close; failure reports address in use;
- default bind `127.0.0.1`; `--proto tcp|udp` default TCP.

Rule spec format passed to pesto:

```text
<bind>/<host_port>:<container_port>
```

Commands:

- add: `pesto -A -t|-u <spec> <socket>`
- remove: `pesto -D -t|-u <spec> <socket>`
- list: `pesto -s <socket>`, parse `HOST` section lines of the form
  `TCP [127.0.0.1]:19091  =>  18081`; `[0.0.0.0]` and `[*]` are parsed.
- remove without container port: list rules, match proto + host port + bind
  (`0.0.0.0` also matches `*`), then delete using the full spec including the
  discovered target port. Pesto rejects host-only deletion when it conflicts
  with a different target port, so full spec is required.
- Never use table replacement/clear modes; only additive `-A`/`-D`.

### 5.4 Sidecar / port semantics observed

- TCP and UDP forwarding to container services bound to loopback and wildcard
  addresses both work.
- Explicit bind `0.0.0.0` shows as `[0.0.0.0]` in pesto and can be removed with
  the same spec.
- Privileged host ports fail as expected for non-root (`ip_unprivileged_port_start=1024`
  in the guest).
- Port conflicts are caught by the preflight bind (Podman-published or arbitrary
  host listeners).
- Sidecar exits when container pid/netns disappears; stale socket files are
  harmless and cleaned on next `port add`.
- Podman inspect/port know nothing about sidecar rules; rules vanish on
  container restart/recreate and on sidecar termination.

## 6. Bubblewrap support

No special code path: `nsmount` targets the sandbox process PID. Observed bwrap
archetype:

- top-level bwrap in host namespaces;
- inner bwrap/sandbox process in a user namespace, mount namespace, pid/net/ipc
  namespaces;
- root is an empty tmpfs constructed from explicit bwrap binds/tmpfs;
- default `--unshare-all` sandbox process had `CapEff=0` in tests; e2e also
  passes `--cap-drop ALL`.

Verified e2e:

- add/read/write/list;
- stacking rejection;
- `remount --ro --noexec` then `--rw --exec`;
- `--mnt-ns /proc/<pid>/ns/mnt` add/list/remove;
- `--no-mkdir` rejection;
- lazy removal with open fd surviving while new opens fail;
- target directory auto-creation inside tmpfs;
- symlink target rejection (covered in Podman e2e section).

## 7. Tests

### 7.1 Rust unit tests

`nsmount::mount::tests`:

- target path normalization (`/data/project`, duplicate slashes, `/`, rejects
  relative and `..`);
- component-aware prefix matching (`/data` not matching `/data2`);
- mountinfo octal escape decoding;
- mount attribute bit mapping.

`podman_live::ports::pesto::tests`:

- host token parsing (`[127.0.0.1]:8080`, `[*]`, `[::1]`);
- parsing fixed `pesto -s` output including HOST vs SPLICE sections;
- rule lookup by proto/bind/host port (including wildcard bind behavior).

### 7.2 E2E (QEMU + pytest)

The pytest suite is opt-in with `PODMAN_LIVE_E2E=1`. Host pytest builds the
static musl binaries and the standalone `tests/probe` guest agent, downloads and
verifies a pinned Debian cloud kernel package, prepares a cached pinned Debian
`sid` guest rootfs using host rootless Podman and `apt-get install
--no-install-recommends` from a timestamped `snapshot.debian.org` archive
(`podman`, `bubblewrap`, `passt`, `util-linux`, `uidmap`, `iproute2`, `kmod`,
`socat`, `passwd`, `netavark`, `aardvark-dns`), then boots QEMU with the pinned
kernel.

The guest runs an unprivileged `tester` user with configured subuid/subgid
mappings, a minimal Debian workload image containing `socat`, `/dev/net/tun`,
and a static probe server on guest port 9090. QEMU forwards a random host
loopback port to the probe; the host helpers issue JSON commands to the probe,
which executes tested operations as `tester` inside the guest. Test state is
isolated per test under `/home/tester/work/<test-id>` and
`/run/podman-live-tests/<test-id>`. Host-side caches, initramfs, Cargo temp
files, and QEMU logs stay under `.tmp/podman-live-tests/`.

Covered:

1. bwrap: add/read/write/list, stack rejection, remount ro/noexec and back,
   `--mnt-ns` add/list/remove, `--no-mkdir`, lazy remove open-fd semantics.
2. Rootless Podman mounts: add/read/write/exec/list, stack rejection, target
   symlink rejection, remount ro/noexec, remove.
3. Rootless Podman ports: TCP add/list/connect/remove, UDP
   add/list/connect/remove, explicit `--bind 0.0.0.0`, privileged port
   rejection, host port conflict rejection.

Verified commands:

```sh
export TMPDIR="$PWD/.tmp"
cargo test --workspace
PODMAN_LIVE_E2E=1 uv run --project tests pytest -q -s tests
uv run --project tests ruff check tests
uv run --project tests ruff format --check tests
cargo build --release --target x86_64-unknown-linux-musl
```

## 8. History / spikes

1. Initial live-mount spike established: unprivileged `nsenter -t PID -m`
   fails, `nsenter -t PID -U -m` works for rootless Podman; direct bind from
   target mntns fails `EINVAL`; temp mntns + `open_tree` + `move_mount` works;
   RWX/ro/noexec/remount/lazy umount work.
2. bwrap investigation found nested userns issue; switched target userns lookup
   to `NS_GET_USERNS` on mntns.
3. Podman 6 port spike found default rootless pasta has no control socket and
   Podman `-p` is immutable after creation.
4. Tried a second `pasta --netns <Podman sandbox path>`; failed because Podman's
   stored netns path is an empty placeholder file outside Podman's private
   mount namespace. Using `/proc/<pid>/ns/net` after entering the owning userns
   succeeded.
5. `pasta --splice-only` sidecar verified with `pesto` TCP/UDP add/delete/list,
   loopback/wildcard container services, bind addresses, low-port/conflict
   behavior, and sidecar termination on container removal.
6. Implemented workspace, unit tests, QEMU/pytest e2e suite, and documentation.

## 9. Out of scope / future

- Rootful Podman, Docker, firejail, slirp4netns/rootlessport backends.
- File bind mounts, idmapped mounts.
- Persistent grant state / reconcile / daemon / HTTP API / TUI.
- Sidecar port forwarding for bubblewrap (mount support already works; ports
  could reuse the same sidecar engine for a user-owned netns).
- IPv6-specific port tests and port range CLI syntax.
- Automatic cleanup of stale sidecar socket files on all commands (currently on
  `port add`).
