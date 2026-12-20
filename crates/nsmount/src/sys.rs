use std::ffi::CStr;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

pub const OPEN_TREE_CLONE: libc::c_uint = 0x01;
pub const OPEN_TREE_CLOEXEC: libc::c_uint = libc::O_CLOEXEC as libc::c_uint;
pub const AT_RECURSIVE: libc::c_int = 0x8000;
pub const MOVE_MOUNT_F_EMPTY_PATH: libc::c_uint = 0x0000_0004;
pub const MOVE_MOUNT_T_EMPTY_PATH: libc::c_uint = 0x0000_0040;
pub const MOUNT_ATTR_RDONLY: u64 = 0x0000_0001;
pub const MOUNT_ATTR_NOSUID: u64 = 0x0000_0002;
pub const MOUNT_ATTR_NODEV: u64 = 0x0000_0004;
pub const MOUNT_ATTR_NOEXEC: u64 = 0x0000_0008;
pub const AT_EMPTY_PATH: libc::c_int = 0x1000;

#[repr(C)]
pub struct MountAttr {
    pub attr_set: u64,
    pub attr_clr: u64,
    pub propagation: u64,
    pub userns_fd: u64,
}

pub unsafe fn open_ns_path(path: &CStr) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub unsafe fn open_tree(dirfd: RawFd, path: &CStr, flags: libc::c_uint) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::syscall(
            libc::SYS_open_tree,
            dirfd,
            path.as_ptr(),
            flags,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

pub unsafe fn move_mount(
    from_dfd: RawFd,
    from_path: &CStr,
    to_dfd: RawFd,
    to_path: &CStr,
    flags: libc::c_uint,
) -> io::Result<()> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_move_mount,
            from_dfd,
            from_path.as_ptr(),
            to_dfd,
            to_path.as_ptr(),
            flags,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub unsafe fn mount_setattr(
    dirfd: RawFd,
    path: &CStr,
    flags: libc::c_uint,
    attr: &MountAttr,
) -> io::Result<()> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            dirfd,
            path.as_ptr(),
            flags,
            attr as *const MountAttr,
            std::mem::size_of::<MountAttr>(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub unsafe fn setns(fd: RawFd, nstype: libc::c_int) -> io::Result<()> {
    let rc = unsafe { libc::setns(fd, nstype) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub unsafe fn unshare(flags: libc::c_int) -> io::Result<()> {
    let rc = unsafe { libc::unshare(flags) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub unsafe fn umount2(path: &CStr, flags: libc::c_int) -> io::Result<()> {
    let rc = unsafe { libc::umount2(path.as_ptr(), flags) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

pub unsafe fn ns_get_userns(ns_fd: RawFd) -> io::Result<OwnedFd> {
    let fd = unsafe { libc::ioctl(ns_fd, libc::NS_GET_USERNS) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub unsafe fn close(fd: RawFd) {
    if fd >= 0 {
        unsafe { libc::close(fd) };
    }
}
