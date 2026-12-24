//! macOS: `fstatat`, `fstat` and `readdir`. Directories are also listed by [`crate::fs::bulk`].

use super::{check, retry};
use crate::fs::stat::{Fields, Kind, Stat, time};
use std::{
    ffi::{CStr, c_int, c_long},
    io,
    os::fd::RawFd,
    ptr::NonNull,
};

/// No flag beyond the common ones is needed to open a file.
pub const OPEN_FLAGS: c_int = 0;

/// Reads metadata of `path` relative to `dir`, with the `AT_*` `flags`.
pub fn stat_raw(dir: RawFd, path: &CStr, flags: c_int, fields: Fields) -> io::Result<Stat> {
    let mut buf = std::mem::MaybeUninit::<libc::stat>::zeroed();

    retry(|| {
        // SAFETY: `path` is NUL-terminated and `buf` is large enough for a `stat`.
        let ret = unsafe { libc::fstatat(dir, path.as_ptr(), buf.as_mut_ptr(), flags) };
        check(c_long::from(ret))
    })?;

    // SAFETY: zero-initialized, and every field is an integer.
    Ok(from_stat(&unsafe { buf.assume_init() }, fields))
}

/// Reads metadata of the open file `fd` itself.
pub fn stat_fd(fd: RawFd, fields: Fields) -> io::Result<Stat> {
    let mut buf = std::mem::MaybeUninit::<libc::stat>::zeroed();

    retry(|| {
        // SAFETY: `buf` is large enough for a `stat`.
        let ret = unsafe { libc::fstat(fd, buf.as_mut_ptr()) };
        check(c_long::from(ret))
    })?;

    // SAFETY: zero-initialized, and every field is an integer.
    Ok(from_stat(&unsafe { buf.assume_init() }, fields))
}

/// The entries of a directory, read with `readdir`.
pub struct Names(NonNull<libc::DIR>);

impl Names {
    /// Reads the directory open as `fd` through a duplicate of `fd`, which stays open; `None` if
    /// it cannot be read.
    pub fn new(fd: RawFd) -> Option<Self> {
        // SAFETY: `fd` is open; the duplicate is owned by the stream from here on.
        let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return None;
        }
        // SAFETY: `dup` is an open directory descriptor.
        let stream = NonNull::new(unsafe { libc::fdopendir(dup) });
        if stream.is_none() {
            // SAFETY: `dup` is open and owned here.
            unsafe { libc::close(dup) };
        }
        stream.map(Self)
    }

    /// The name and `d_type` of the next entry but `.` and `..`; `None` at the end.
    pub fn read(&mut self) -> Option<(&[u8], u8)> {
        loop {
            // SAFETY: the stream is open.
            let ent = NonNull::new(unsafe { libc::readdir(self.0.as_ptr()) })?.as_ptr();
            // SAFETY: `readdir` returned an entry with a NUL-terminated name, valid until the
            // next call. It may be shorter than `dirent`, so no reference to it is made.
            let (name, d_type) = unsafe {
                (
                    CStr::from_ptr((&raw const (*ent).d_name).cast()),
                    (*ent).d_type,
                )
            };

            if name != c"." && name != c".." {
                return Some((name.to_bytes(), d_type));
            }
        }
    }
}

impl Drop for Names {
    fn drop(&mut self) {
        // SAFETY: the stream is open and owned here.
        unsafe { libc::closedir(self.0.as_ptr()) };
    }
}

/// A [`Stat`] with the values `std::fs::Metadata` gives for `s`; only the timestamps in `fields`
/// are converted.
// `std` reads `st_dev` (an `i32`) with `as u64`, which sign-extends; this does the same.
#[allow(clippy::cast_sign_loss)]
fn from_stat(s: &libc::stat, fields: Fields) -> Stat {
    Stat {
        kind: Kind::from_mode(u32::from(s.st_mode)),
        mode: u32::from(s.st_mode),
        size: s.st_size as u64,
        blocks: s.st_blocks as u64,
        ino: s.st_ino,
        dev: s.st_dev as u64,
        nlink: u64::from(s.st_nlink),
        uid: s.st_uid,
        gid: s.st_gid,
        no_xattrs: false,
        modified: time(fields.modified, s.st_mtime, s.st_mtime_nsec),
        accessed: time(fields.accessed, s.st_atime, s.st_atime_nsec),
        created: time(fields.created, s.st_birthtime, s.st_birthtime_nsec),
    }
}
