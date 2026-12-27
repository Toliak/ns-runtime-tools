use std::ffi::CString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::sys::{self, MountAttr, AT_EMPTY_PATH, AT_RECURSIVE, MOUNT_ATTR_NODEV,
    MOUNT_ATTR_NOEXEC, MOUNT_ATTR_NOSUID, MOUNT_ATTR_RDONLY, MOVE_MOUNT_F_EMPTY_PATH,
    MOVE_MOUNT_T_EMPTY_PATH, OPEN_TREE_CLONE, OPEN_TREE_CLOEXEC};

#[derive(Clone, Debug, Default)]
pub struct MountOptions {
    pub read_only: Option<bool>,
    pub noexec: Option<bool>,
    pub nosuid: Option<bool>,
    pub nodev: Option<bool>,
    pub recursive: bool,
}

impl MountOptions {
    pub fn has_changes(&self) -> bool {
        self.read_only.is_some()
            || self.noexec.is_some()
            || self.nosuid.is_some()
            || self.nodev.is_some()
    }

    pub fn attrs(&self) -> MountAttr {
        let mut set = 0u64;
        let mut clr = 0u64;
        for (value, bit) in [
            (self.read_only, MOUNT_ATTR_RDONLY),
            (self.noexec, MOUNT_ATTR_NOEXEC),
            (self.nosuid, MOUNT_ATTR_NOSUID),
            (self.nodev, MOUNT_ATTR_NODEV),
        ] {
            match value {
                Some(true) => set |= bit,
                Some(false) => clr |= bit,
                None => {}
            }
        }
        MountAttr {
            attr_set: set,
            attr_clr: clr,
            propagation: 0,
            userns_fd: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Target {
    Pid(u32),
    MountNamespace {
        mnt_ns: PathBuf,
        user_ns: Option<PathBuf>,
    },
}

#[derive(Debug)]
pub struct TargetFds {
    pub userns: Option<std::os::fd::OwnedFd>,
    pub mntns: std::os::fd::OwnedFd,
    pub enter_userns: bool,
}

#[derive(Clone, Copy, Debug)]
#[repr(i32)]
pub enum Step {
    EnterUserNamespace = 1,
    UnshareMountNamespace = 2,
    OpenTree = 3,
    EnterMountNamespace = 4,
    TargetPath = 5,
    MoveMount = 6,
    SetAttrs = 7,
    Umount = 8,
    Invalid = 9,
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Step::EnterUserNamespace => "enter user namespace",
            Step::UnshareMountNamespace => "unshare mount namespace",
            Step::OpenTree => "open_tree",
            Step::EnterMountNamespace => "enter mount namespace",
            Step::TargetPath => "resolve target path",
            Step::MoveMount => "move_mount",
            Step::SetAttrs => "set mount attributes",
            Step::Umount => "umount2",
            Step::Invalid => "worker",
        }
    }
}

pub fn cstring_from_path(path: &Path) -> Result<CString, crate::Error> {
    use std::os::unix::ffi::OsStrExt;
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| crate::Error::InvalidArgument(format!("path contains NUL: {path:?}")))
}

struct PreparedPath {
    components: Vec<CString>,
    path: CString,
}

fn prepare_target_path(path: &Path) -> Result<PreparedPath, crate::Error> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    if !bytes.starts_with(b"/") {
        return Err(crate::Error::InvalidArgument(format!(
            "target path must be absolute: {path:?}"
        )));
    }
    let mut components = Vec::new();
    let mut normalized = Vec::new();
    normalized.push(b'/');
    for component in bytes.split(|b| *b == b'/') {
        if component.is_empty() || component == b"." {
            continue;
        }
        if component == b".." {
            return Err(crate::Error::InvalidArgument(format!(
                "target path must not contain '..': {path:?}"
            )));
        }
        components.push(CString::new(component.to_vec()).map_err(|_| {
            crate::Error::InvalidArgument(format!("target path contains NUL: {path:?}"))
        })?);
        normalized.extend_from_slice(component);
        normalized.push(b'/');
    }
    // Preserve a canonical absolute path with a single trailing slash removed.
    if normalized.len() > 1 {
        normalized.pop();
    }
    Ok(PreparedPath {
        components,
        path: CString::new(normalized)
            .map_err(|_| crate::Error::InvalidArgument(format!("target path contains NUL: {path:?}")))?,
    })
}

fn self_userns_identity() -> Result<(u64, u64), crate::Error> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata("/proc/self/ns/user")
        .map_err(|e| crate::Error::io("stat /proc/self/ns/user", e))?;
    Ok((meta.dev(), meta.ino()))
}

fn fd_ns_identity(fd: std::os::fd::RawFd) -> Result<(u64, u64), crate::Error> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd, &mut stat) };
    if rc < 0 {
        return Err(crate::Error::io(
            "fstat namespace fd",
            io::Error::last_os_error(),
        ));
    }
    Ok((stat.st_dev, stat.st_ino))
}

pub fn open_target(target: &Target) -> Result<TargetFds, crate::Error> {
    use std::os::fd::AsRawFd;

    let (userns, mntns) = match target {
        Target::Pid(pid) => {
            let mnt_path = format!("/proc/{pid}/ns/mnt");
            let mnt_c = CString::new(mnt_path).unwrap();
            let mnt = unsafe { sys::open_ns_path(&mnt_c) }
                .map_err(|e| crate::Error::io(format!("open /proc/{pid}/ns/mnt"), e))?;
            // The user namespace that owns the mount namespace is not always the
            // process's current user namespace (bwrap, for example, may switch to
            // a nested user namespace after creating its mount namespace).
            let user = unsafe { sys::ns_get_userns(mnt.as_raw_fd()) }
                .map_err(|e| crate::Error::io("get owning user namespace of mount namespace", e))?;
            (user, mnt)
        }
        Target::MountNamespace { mnt_ns, user_ns } => {
            let mnt_c = cstring_from_path(mnt_ns)?;
            let mnt = unsafe { sys::open_ns_path(&mnt_c) }
                .map_err(|e| crate::Error::io(format!("open mount namespace {}", mnt_ns.display()), e))?;
            let user = if let Some(path) = user_ns {
                let c = cstring_from_path(path)?;
                unsafe { sys::open_ns_path(&c) }
                    .map_err(|e| crate::Error::io(format!("open user namespace {}", path.display()), e))?
            } else {
                unsafe { sys::ns_get_userns(mnt.as_raw_fd()) }
                    .map_err(|e| crate::Error::io("get owning user namespace of mount namespace", e))?
            };
            (user, mnt)
        }
    };

    let self_id = self_userns_identity()?;
    let target_id = fd_ns_identity(userns.as_raw_fd())?;
    let enter_userns = self_id != target_id;
    if !enter_userns && sys::current_euid() != 0 {
        return Err(crate::Error::Unsupported(
            "target mount namespace is not owned by a user namespace of the current user; \
             rootless target required (rootful/firejail targets are not supported)"
                .into(),
        ));
    }

    Ok(TargetFds {
        userns: Some(userns),
        mntns,
        enter_userns,
    })
}

fn child_setup_namespaces(fds: &TargetFds) -> Result<(), (Step, i32)> {
    use std::os::fd::AsRawFd;
    if fds.enter_userns {
        let fd = fds.userns.as_ref().expect("userns fd").as_raw_fd();
        if let Err(e) = unsafe { sys::setns(fd, libc::CLONE_NEWUSER) } {
            return Err((Step::EnterUserNamespace, e.raw_os_error().unwrap_or(libc::EIO)));
        }
    }
    if let Err(e) = unsafe { sys::unshare(libc::CLONE_NEWNS) } {
        return Err((Step::UnshareMountNamespace, e.raw_os_error().unwrap_or(libc::EIO)));
    }
    Ok(())
}

fn child_enter_mntns(fds: &TargetFds) -> Result<(), (Step, i32)> {
    use std::os::fd::AsRawFd;
    let fd = fds.mntns.as_raw_fd();
    if let Err(e) = unsafe { sys::setns(fd, libc::CLONE_NEWNS) } {
        return Err((Step::EnterMountNamespace, e.raw_os_error().unwrap_or(libc::EIO)));
    }
    Ok(())
}

struct ChildFds {
    fds: Vec<libc::c_int>,
}

impl ChildFds {
    fn new() -> Self {
        Self { fds: Vec::new() }
    }

    fn push(&mut self, fd: libc::c_int) -> libc::c_int {
        self.fds.push(fd);
        fd
    }

    unsafe fn close_all(&mut self) {
        for fd in self.fds.drain(..) {
            unsafe { sys::close(fd) };
        }
    }
}

fn child_open_target(
    components: &[CString],
    allow_mkdir: bool,
    opened: &mut ChildFds,
) -> Result<libc::c_int, (Step, i32)> {
    let root = unsafe {
        libc::open(
            b"/\0".as_ptr() as *const libc::c_char,
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root < 0 {
        return Err((Step::TargetPath, last_errno()));
    }
    let mut cur = opened.push(root);

    for component in components {
        let mut attempts = 0;
        loop {
            let fd = unsafe {
                libc::openat(
                    cur,
                    component.as_ptr(),
                    libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd >= 0 {
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                if unsafe { libc::fstat(fd, &mut st) } < 0 {
                    let err = last_errno();
                    unsafe { sys::close(fd) };
                    return Err((Step::TargetPath, err));
                }
                if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                    unsafe { sys::close(fd) };
                    return Err((Step::TargetPath, libc::ELOOP));
                }
                opened.push(fd);
                cur = fd;
                break;
            }
            let err = last_errno();
            if err == libc::ENOENT && allow_mkdir && attempts == 0 {
                attempts += 1;
                let rc = unsafe { libc::mkdirat(cur, component.as_ptr(), 0o755) };
                if rc < 0 {
                    let mkerr = last_errno();
                    if mkerr != libc::EEXIST {
                        return Err((Step::TargetPath, mkerr));
                    }
                }
                continue;
            }
            if err == libc::ELOOP || err == libc::ENOTDIR {
                return Err((Step::TargetPath, libc::ELOOP));
            }
            return Err((Step::TargetPath, err));
        }
    }
    Ok(cur)
}

fn last_errno() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)
}

fn child_apply_attrs(target_fd: libc::c_int, options: &MountOptions) -> Result<(), (Step, i32)> {
    if !options.has_changes() {
        return Ok(());
    }
    let attr = options.attrs();
    let flags = AT_EMPTY_PATH as libc::c_uint
        | if options.recursive { AT_RECURSIVE as libc::c_uint } else { 0 };
    let empty = c"";
    if let Err(e) = unsafe { sys::mount_setattr(target_fd, empty, flags, &attr) } {
        return Err((Step::SetAttrs, e.raw_os_error().unwrap_or(libc::EIO)));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct AddOptions {
    pub flags: MountOptions,
    pub mkdir: bool,
}

struct AddRequest {
    src: CString,
    target_path: PreparedPath,
    options: AddOptions,
}

pub fn add_mount(
    target: &Target,
    src: &Path,
    dst: &Path,
    options: AddOptions,
) -> Result<(), crate::Error> {
    let src = std::fs::canonicalize(src)
        .map_err(|e| crate::Error::io(format!("canonicalize source {}", src.display()), e))?;
    let meta = std::fs::metadata(&src)
        .map_err(|e| crate::Error::io(format!("stat source {}", src.display()), e))?;
    if !meta.is_dir() {
        return Err(crate::Error::InvalidArgument(format!(
            "source must be a directory: {}",
            src.display()
        )));
    }
    let target_path = prepare_target_path(dst)?;
    {
        use std::os::unix::ffi::OsStringExt;
        let normalized = PathBuf::from(std::ffi::OsString::from_vec(
            target_path.path.as_bytes().to_vec(),
        ));
        if let Ok(entries) = list_mounts(target, &normalized) {
            if entries.iter().any(|e| e.mount_point == normalized) {
                return Err(crate::Error::InvalidArgument(format!(
                    "target is already a mount point: {}",
                    dst.display()
                )));
            }
        }
    }
    let src_c = cstring_from_path(&src)?;
    let fds = open_target(target)?;
    let req = AddRequest {
        src: src_c,
        target_path,
        options,
    };
    run_worker("mount add", |fds| child_add(&req, fds), fds)
}

fn child_add(req: &AddRequest, fds: &TargetFds) -> Result<(), (Step, i32)> {
    let mut opened = ChildFds::new();
    let result = (|| {
        child_setup_namespaces(fds)?;
        let flags = OPEN_TREE_CLONE
            | OPEN_TREE_CLOEXEC
            | if req.options.flags.recursive {
                AT_RECURSIVE as libc::c_uint
            } else {
                0
            };
        let tree = unsafe { sys::open_tree(libc::AT_FDCWD, &req.src, flags) }
            .map_err(|e| (Step::OpenTree, e.raw_os_error().unwrap_or(libc::EIO)))?;
        let tree_fd = opened.push(std::os::fd::IntoRawFd::into_raw_fd(tree));

        child_enter_mntns(fds)?;

        let target_fd = child_open_target(&req.target_path.components, req.options.mkdir, &mut opened)?;
        let empty = c"";
        let move_flags = MOVE_MOUNT_F_EMPTY_PATH | MOVE_MOUNT_T_EMPTY_PATH;
        if let Err(e) = unsafe {
            sys::move_mount(
                tree_fd,
                empty,
                target_fd,
                empty,
                move_flags,
            )
        } {
            // Some kernels do not accept a target fd for move_mount; fall back to
            // the already validated absolute target path string.
            if e.raw_os_error() == Some(libc::EINVAL) {
                if let Err(e2) = unsafe {
                    sys::move_mount(
                        tree_fd,
                        empty,
                        libc::AT_FDCWD,
                        &req.target_path.path,
                        MOVE_MOUNT_F_EMPTY_PATH,
                    )
                } {
                    return Err((Step::MoveMount, e2.raw_os_error().unwrap_or(libc::EIO)));
                }
            } else {
                return Err((Step::MoveMount, e.raw_os_error().unwrap_or(libc::EIO)));
            }
        }

        if req.options.flags.has_changes() {
            // Re-open the target after attaching the mount so the fd refers to the
            // new mount rather than the covered directory.
            let attached_fd =
                child_open_target(&req.target_path.components, false, &mut opened)?;
            child_apply_attrs(attached_fd, &req.options.flags)?;
        }
        Ok(())
    })();
    unsafe { opened.close_all() };
    result
}

pub fn remount(target: &Target, dst: &Path, options: MountOptions) -> Result<(), crate::Error> {
    if !options.has_changes() {
        return Err(crate::Error::InvalidArgument(
            "remount requires at least one flag".into(),
        ));
    }
    let prepared = prepare_target_path(dst)?;
    let fds = open_target(target)?;
    let req = (prepared, options);
    run_worker("mount remount", |fds| child_remount(&req, fds), fds)
}

fn child_remount(
    req: &(PreparedPath, MountOptions),
    fds: &TargetFds,
) -> Result<(), (Step, i32)> {
    let mut opened = ChildFds::new();
    let result = (|| {
        child_setup_namespaces(fds)?;
        child_enter_mntns(fds)?;
        let target_fd = child_open_target(&req.0.components, false, &mut opened)?;
        child_apply_attrs(target_fd, &req.1)?;
        Ok(())
    })();
    unsafe { opened.close_all() };
    result
}

pub fn remove_mount(target: &Target, dst: &Path, lazy: bool) -> Result<(), crate::Error> {
    let prepared = prepare_target_path(dst)?;
    let fds = open_target(target)?;
    let req = (prepared, lazy);
    run_worker("mount remove", |fds| child_remove(&req, fds), fds)
}

fn child_remove(req: &(PreparedPath, bool), fds: &TargetFds) -> Result<(), (Step, i32)> {
    let mut opened = ChildFds::new();
    let result = (|| {
        child_setup_namespaces(fds)?;
        child_enter_mntns(fds)?;
        // Validate target path components (no symlinks) before calling umount2.
        let _target_fd = child_open_target(&req.0.components, false, &mut opened)?;
        let flags = if req.1 { libc::MNT_DETACH } else { 0 };
        unsafe { sys::umount2(&req.0.path, flags) }
            .map_err(|e| (Step::Umount, e.raw_os_error().unwrap_or(libc::EIO)))?;
        Ok(())
    })();
    unsafe { opened.close_all() };
    result
}

fn run_worker<F>(
    operation: &'static str,
    child_fn: F,
    fds: TargetFds,
) -> Result<(), crate::Error>
where
    F: FnOnce(&TargetFds) -> Result<(), (Step, i32)>,
{
    let mut pipe_fds = [0i32; 2];
    if unsafe { libc::pipe2(pipe_fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(crate::Error::io("create worker pipe", io::Error::last_os_error()));
    }
    let (read_fd, write_fd) = (pipe_fds[0], pipe_fds[1]);
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        let err = io::Error::last_os_error();
        unsafe {
            sys::close(read_fd);
            sys::close(write_fd);
        }
        return Err(crate::Error::io("fork namespace worker", err));
    }
    if pid == 0 {
        unsafe { sys::close(read_fd) };
        // The boxed closure may capture allocations made in the parent. It is
        // consumed in the child and the child only invokes raw syscalls before
        // calling _exit, so no Rust destructors or allocator locks run.
        let result = child_fn(&fds);
        let (step, errno) = match result {
            Ok(()) => (0i32, 0i32),
            Err((step, errno)) => (step as i32, errno),
        };
        let msg = [step, errno];
        unsafe {
            libc::write(
                write_fd,
                msg.as_ptr() as *const libc::c_void,
                std::mem::size_of_val(&msg),
            );
            sys::close(write_fd);
            libc::_exit(0);
        }
    }

    unsafe { sys::close(write_fd) };
    let mut msg = [0i32; 2];
    let mut total = 0usize;
    let want = std::mem::size_of_val(&msg);
    while total < want {
        let n = unsafe {
            libc::read(
                read_fd,
                (msg.as_mut_ptr() as *mut u8).add(total) as *mut libc::c_void,
                want - total,
            )
        };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    unsafe { sys::close(read_fd) };

    let mut status = 0i32;
    loop {
        let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
        if rc < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        break;
    }

    if total < want {
        return Err(crate::Error::WorkerCrashed { operation });
    }
    let step = match msg[0] {
        1 => Step::EnterUserNamespace,
        2 => Step::UnshareMountNamespace,
        3 => Step::OpenTree,
        4 => Step::EnterMountNamespace,
        5 => Step::TargetPath,
        6 => Step::MoveMount,
        7 => Step::SetAttrs,
        8 => Step::Umount,
        _ => Step::Invalid,
    };
    if msg[0] != 0 {
        return Err(crate::Error::Worker {
            operation,
            step: step.as_str(),
            source: io::Error::from_raw_os_error(msg[1]),
        });
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct MountInfoEntry {
    pub mount_point: PathBuf,
    pub root: PathBuf,
    pub mount_options: String,
    pub fstype: String,
    pub source: String,
    pub read_only: bool,
    pub noexec: bool,
    pub nosuid: bool,
    pub nodev: bool,
}

impl fmt::Display for MountInfoEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}{}{}{} root={} fstype={} source={}",
            self.mount_point.display(),
            if self.read_only { "ro" } else { "rw" },
            if self.noexec { ",noexec" } else { "" },
            if self.nosuid { ",nosuid" } else { "" },
            if self.nodev { ",nodev" } else { "" },
            self.root.display(),
            self.fstype,
            self.source,
        )
    }
}

pub fn list_mounts(target: &Target, prefix: &Path) -> Result<Vec<MountInfoEntry>, crate::Error> {
    let pid = match target {
        Target::Pid(pid) => *pid,
        Target::MountNamespace { mnt_ns, .. } => find_pid_for_mnt_ns(mnt_ns)?,
    };
    let data = std::fs::read_to_string(format!("/proc/{pid}/mountinfo"))
        .map_err(|e| crate::Error::io(format!("read /proc/{pid}/mountinfo"), e))?;
    let prefix = normalize_prefix(prefix)?;
    Ok(parse_mountinfo(&data, &prefix))
}

fn parse_mountinfo(data: &str, prefix: &Path) -> Vec<MountInfoEntry> {
    let mut entries = Vec::new();
    for line in data.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 7 {
            continue;
        }
        let Some(sep) = fields.iter().position(|f| *f == "-") else {
            continue;
        };
        if sep + 2 >= fields.len() {
            continue;
        }
        let mount_point = decode_mountinfo_path(fields[4]);
        if !path_under_prefix(&mount_point, prefix) {
            continue;
        }
        let opts: Vec<&str> = fields[5].split(',').collect();
        entries.push(MountInfoEntry {
            mount_point,
            root: decode_mountinfo_path(fields[3]),
            mount_options: fields[5].to_string(),
            fstype: fields[sep + 1].to_string(),
            source: decode_mountinfo_path(fields[sep + 2])
                .to_string_lossy()
                .into_owned(),
            read_only: opts.contains(&"ro"),
            noexec: opts.contains(&"noexec"),
            nosuid: opts.contains(&"nosuid"),
            nodev: opts.contains(&"nodev"),
        });
    }
    entries.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    entries
}

fn normalize_prefix(prefix: &Path) -> Result<PathBuf, crate::Error> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = prefix.as_os_str().as_bytes();
    if !bytes.starts_with(b"/") {
        return Err(crate::Error::InvalidArgument(format!(
            "prefix must be absolute: {prefix:?}"
        )));
    }
    let normalized = prepare_target_path(prefix)?;
    use std::os::unix::ffi::OsStringExt;
    Ok(PathBuf::from(std::ffi::OsString::from_vec(
        normalized.path.into_bytes(),
    )))
}

fn path_under_prefix(path: &Path, prefix: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if prefix == Path::new("/") {
        return true;
    }
    if path == prefix {
        return true;
    }
    let p = prefix.as_os_str().as_bytes();
    let q = path.as_os_str().as_bytes();
    q.starts_with(p) && q.get(p.len()) == Some(&b'/')
}

fn find_pid_for_mnt_ns(path: &Path) -> Result<u32, crate::Error> {
    use std::os::unix::fs::MetadataExt;
    let want = std::fs::metadata(path)
        .map_err(|e| crate::Error::io(format!("stat mount namespace {}", path.display()), e))?;
    for entry in std::fs::read_dir("/proc")
        .map_err(|e| crate::Error::io("read /proc", e))?
    {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(pid) = name.parse::<u32>() else { continue };
        let Ok(meta) = std::fs::metadata(format!("/proc/{pid}/ns/mnt")) else { continue };
        if meta.dev() == want.dev() && meta.ino() == want.ino() {
            return Ok(pid);
        }
    }
    Err(crate::Error::Unsupported(
        "cannot find a process in the requested mount namespace for listing (use --pid)".into(),
    ))
}

fn decode_mountinfo_path(raw: &str) -> PathBuf {
    let mut out = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let oct = &bytes[i + 1..i + 4];
            if oct.iter().all(|b| (b'0'..=b'7').contains(b)) {
                let val = ((oct[0] - b'0') << 6) | ((oct[1] - b'0') << 3) | (oct[2] - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(out))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_path_normalization() {
        let p = prepare_target_path(Path::new("/data/project")).unwrap();
        assert_eq!(p.path.to_str().unwrap(), "/data/project");
        assert_eq!(p.components.len(), 2);

        let p = prepare_target_path(Path::new("/data//project/")).unwrap();
        assert_eq!(p.path.to_str().unwrap(), "/data/project");

        let p = prepare_target_path(Path::new("/")).unwrap();
        assert_eq!(p.path.to_str().unwrap(), "/");
        assert!(p.components.is_empty());

        assert!(prepare_target_path(Path::new("data/project")).is_err());
        assert!(prepare_target_path(Path::new("/data/../etc")).is_err());
    }

    #[test]
    fn prefix_matching_is_component_aware() {
        let prefix = Path::new("/data");
        assert!(path_under_prefix(Path::new("/data"), prefix));
        assert!(path_under_prefix(Path::new("/data/project"), prefix));
        assert!(!path_under_prefix(Path::new("/data2"), prefix));
        assert!(!path_under_prefix(Path::new("/other"), prefix));
        assert!(path_under_prefix(Path::new("/anything"), Path::new("/")));
    }

    #[test]
    fn mountinfo_escapes_are_decoded() {
        assert_eq!(
            decode_mountinfo_path("/data/with\\040space"),
            PathBuf::from("/data/with space")
        );
        assert_eq!(
            decode_mountinfo_path("/data/line\\012break\\134"),
            PathBuf::from("/data/line\nbreak\\")
        );
    }

    #[test]
    fn mountinfo_entries_include_root_fstype_and_source() {
        let data = concat!(
            "36 35 98:0 /home/user/with\\040space /data/project rw,noexec - ext4 /dev/disk\\040one rw\n",
            "37 35 0:42 / /data ro,nosuid - tmpfs tmpfs rw\n",
            "38 35 0:43 / /data2 rw - tmpfs tmpfs rw\n",
            "39 35 0:44 / /other rw - tmpfs tmpfs rw\n",
        );
        let entries = parse_mountinfo(data, Path::new("/data"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].mount_point, PathBuf::from("/data"));
        assert_eq!(entries[0].root, PathBuf::from("/"));
        assert_eq!(entries[0].fstype, "tmpfs");
        assert_eq!(entries[0].source, "tmpfs");
        assert!(entries[0].read_only);
        assert!(entries[0].nosuid);
        assert!(!entries[0].noexec);
        assert_eq!(entries[1].mount_point, PathBuf::from("/data/project"));
        assert_eq!(entries[1].root, PathBuf::from("/home/user/with space"));
        assert_eq!(entries[1].fstype, "ext4");
        assert_eq!(entries[1].source, "/dev/disk one");
        assert!(!entries[1].read_only);
        assert!(entries[1].noexec);
        assert_eq!(
            entries[1].to_string(),
            "/data/project rw,noexec root=/home/user/with space fstype=ext4 source=/dev/disk one"
        );
    }

    #[test]
    fn mount_attrs_map_read_only_exec_suid_dev() {
        let opts = MountOptions {
            read_only: Some(true),
            noexec: Some(false),
            nosuid: Some(true),
            nodev: None,
            recursive: false,
        };
        let attr = opts.attrs();
        assert_eq!(attr.attr_set, MOUNT_ATTR_RDONLY | MOUNT_ATTR_NOSUID);
        assert_eq!(attr.attr_clr, MOUNT_ATTR_NOEXEC);
    }
}
