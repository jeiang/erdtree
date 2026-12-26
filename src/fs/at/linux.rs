//! Linux: `getdents64`, `statx` (with `fstatat64` as the fallback) and `fstatfs`.

use super::{check, retry};
use crate::fs::{
    probe::Probed,
    stat::{Fields, Kind, Stat, time},
};
use std::{
    ffi::{CStr, c_char, c_int, c_long, c_void},
    io,
    os::fd::RawFd,
};

/// `statx`; without it, metadata comes from `fstatat`.
static STATX: Probed = Probed::new();

/// `O_LARGEFILE` is zero on 64-bit targets. On 32-bit glibc, `openat` and `open` do not set it,
/// and without it the kernel refuses (`EOVERFLOW`) to open a file of 2 GiB or more.
pub const OPEN_FLAGS: c_int = libc::O_LARGEFILE;

/// Makes room for 1024 open files, if the limit allows as many. To be called before the first
/// thread starts: once threads share the table of open files, the kernel enlarges it only after
/// waiting for every CPU (`synchronize_rcu`), and every `open` stops for milliseconds.
pub fn reserve_open_files() {
    const LAST: c_int = 1023;

    // SAFETY: duplicates standard error, which may be closed, and closes the duplicate.
    unsafe {
        let fd = libc::fcntl(libc::STDERR_FILENO, libc::F_DUPFD_CLOEXEC, LAST);
        if fd >= 0 {
            libc::close(fd);
        }
    }
}

/// Reads directory entries of `fd` into `buf` with `getdents64`. Returns the number of bytes
/// read; zero is the end of the directory.
pub fn getdents(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    retry(|| {
        // SAFETY: the kernel writes at most `buf.len()` bytes into `buf`.
        let n = unsafe {
            libc::syscall(
                libc::SYS_getdents64,
                libc::c_long::from(fd),
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len(),
            )
        };
        check(n).map(|n| usize::try_from(n).unwrap_or(0))
    })
}

/// One entry of a `getdents64` buffer.
pub struct Dirent<'a> {
    pub ino: u64,
    /// The `d_type` field; `None` for `DT_UNKNOWN`.
    pub kind: Option<Kind>,
    /// The name, without the terminating NUL.
    pub name: &'a [u8],
}

/// Calls `f` with each entry of the first `len` bytes of `buf`, which `getdents` filled. A
/// malformed record ends the walk over the buffer. Returns whether the directory is known to end
/// there, so that another read would return nothing.
///
/// At the end, ext4, Btrfs and tmpfs (since Linux 6.14) give the last entry the largest 32- or
/// 64-bit number as the position to go on from. On Btrfs, an entry that did not fit into `buf` can
/// have that position too, so it only counts when there is room for another record.
pub fn for_each_dirent(buf: &[u8], len: usize, mut f: impl FnMut(Dirent<'_>)) -> bool {
    // struct linux_dirent64 { u64 d_ino; i64 d_off; u16 d_reclen; u8 d_type; char d_name[]; }
    const NAME: usize = 19;
    // A name of 255 bytes and its NUL, padded.
    const LONGEST: usize = (NAME + 256).next_multiple_of(8);

    let has_room = buf.len().saturating_sub(len) >= LONGEST;
    let buf = &buf[..len.min(buf.len())];
    let mut at = 0;
    let mut next = 0;

    while let Some(head) = buf.get(at..at + NAME) {
        let reclen = usize::from(u16::from_ne_bytes([head[16], head[17]]));
        let Some(record) = buf.get(at..at + reclen).filter(|_| reclen > NAME) else {
            return false;
        };

        let field = &record[NAME..];
        let name = CStr::from_bytes_until_nul(field).map_or(field, CStr::to_bytes);

        f(Dirent {
            ino: u64::from_ne_bytes([
                head[0], head[1], head[2], head[3], head[4], head[5], head[6], head[7],
            ]),
            kind: Kind::from_dtype(head[18]),
            name,
        });

        next = i64::from_ne_bytes([
            head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
        ]);
        at += reclen;
    }

    has_room && (next == i64::from(i32::MAX) || next == i64::MAX)
}

/// The layout of `struct statx_timestamp`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Timestamp {
    sec: i64,
    nsec: u32,
    _reserved: i32,
}

/// The layout of `struct statx` (256 bytes on every architecture).
#[repr(C)]
struct Statx {
    mask: u32,
    _blksize: u32,
    _attributes: u64,
    nlink: u32,
    uid: u32,
    gid: u32,
    mode: u16,
    _pad: u16,
    ino: u64,
    size: u64,
    blocks: u64,
    _attributes_mask: u64,
    atime: Timestamp,
    btime: Timestamp,
    _ctime: Timestamp,
    mtime: Timestamp,
    _rdev_major: u32,
    _rdev_minor: u32,
    dev_major: u32,
    dev_minor: u32,
    _rest: [u64; 14],
}

const _: () = assert!(size_of::<Statx>() == 256);

const STATX_TYPE: u32 = 0x1;
const STATX_MODE: u32 = 0x2;
const STATX_NLINK: u32 = 0x4;
const STATX_UID: u32 = 0x8;
const STATX_GID: u32 = 0x10;
const STATX_ATIME: u32 = 0x20;
const STATX_MTIME: u32 = 0x40;
const STATX_INO: u32 = 0x100;
const STATX_SIZE: u32 = 0x200;
const STATX_BLOCKS: u32 = 0x400;
const STATX_BTIME: u32 = 0x800;

/// Reads metadata of `path` relative to `dir`, with the `AT_*` `flags`.
pub fn stat_raw(dir: RawFd, path: &CStr, flags: c_int, fields: Fields) -> io::Result<Stat> {
    STATX
        .run(|| statx(dir, path, flags, fields))
        .unwrap_or_else(|| fstatat(dir, path, flags, fields))
}

/// Reads metadata of the open file `fd` itself.
pub fn stat_fd(fd: RawFd, fields: Fields) -> io::Result<Stat> {
    stat_raw(fd, c"", libc::AT_EMPTY_PATH, fields)
}

/// `statx` asking for the fields the walk uses.
// The mask has few bits set, so it fits `c_long`, which is 32 bits wide on 32-bit targets and
// 64 bits wide elsewhere: neither `as` is lossy, and `From` exists on only one of the two.
#[allow(clippy::cast_possible_wrap, clippy::cast_lossless)]
fn statx(dir: RawFd, path: &CStr, flags: c_int, fields: Fields) -> io::Result<Stat> {
    let mut mask = STATX_TYPE
        | STATX_MODE
        | STATX_NLINK
        | STATX_UID
        | STATX_GID
        | STATX_INO
        | STATX_SIZE
        | STATX_BLOCKS;

    if fields.modified {
        mask |= STATX_MTIME;
    }
    if fields.accessed {
        mask |= STATX_ATIME;
    }
    if fields.created {
        mask |= STATX_BTIME;
    }

    let mut buf = std::mem::MaybeUninit::<Statx>::zeroed();

    retry(|| {
        // SAFETY: `path` is NUL-terminated; the kernel fills at most 256 bytes of `buf`.
        let ret = unsafe {
            libc::syscall(
                libc::SYS_statx,
                c_long::from(dir),
                path.as_ptr().cast::<c_char>(),
                c_long::from(flags),
                mask as c_long,
                buf.as_mut_ptr(),
            )
        };
        check(ret)
    })?;

    // SAFETY: zero-initialized, and every field is an integer.
    let s = unsafe { buf.assume_init() };

    Ok(Stat {
        kind: Kind::from_mode(u32::from(s.mode)),
        mode: u32::from(s.mode),
        size: s.size,
        blocks: s.blocks,
        ino: s.ino,
        dev: libc::makedev(s.dev_major, s.dev_minor),
        nlink: u64::from(s.nlink),
        uid: s.uid,
        gid: s.gid,
        modified: time(s.mask & STATX_MTIME != 0, s.mtime.sec, s.mtime.nsec),
        accessed: time(s.mask & STATX_ATIME != 0, s.atime.sec, s.atime.nsec),
        created: time(s.mask & STATX_BTIME != 0, s.btime.sec, s.btime.nsec),
    })
}

/// The fallback of [`statx`]. The integer types of `stat64` differ between architectures.
#[allow(clippy::useless_conversion, clippy::unnecessary_cast)]
fn fstatat(dir: RawFd, path: &CStr, flags: c_int, fields: Fields) -> io::Result<Stat> {
    let mut buf = std::mem::MaybeUninit::<libc::stat64>::zeroed();

    retry(|| {
        // SAFETY: `path` is NUL-terminated and `buf` is large enough for a `stat64`.
        let ret = unsafe { libc::fstatat64(dir, path.as_ptr(), buf.as_mut_ptr(), flags) };
        check(c_long::from(ret))
    })?;

    // SAFETY: zero-initialized, and every field is an integer.
    let s = unsafe { buf.assume_init() };

    Ok(Stat {
        kind: Kind::from_mode(s.st_mode),
        mode: s.st_mode,
        size: u64::try_from(s.st_size).unwrap_or(0),
        blocks: u64::try_from(s.st_blocks).unwrap_or(0),
        ino: s.st_ino,
        dev: s.st_dev,
        nlink: u64::from(s.st_nlink),
        uid: s.st_uid,
        gid: s.st_gid,
        modified: time(fields.modified, i64::from(s.st_mtime), s.st_mtime_nsec),
        accessed: time(fields.accessed, i64::from(s.st_atime), s.st_atime_nsec),
        created: None,
    })
}

/// Whether the file system of the directory open as `fd` returns directory entries in an order
/// unrelated to inode numbers, or is remote: sorting entries by inode number would not help
/// there. The magic numbers are those `gnulib` uses for `fts`.
// `f_type` is signed or unsigned and 32 or 64 bits wide, depending on the architecture and libc.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::unnecessary_cast
)]
pub fn inode_order_is_useless(fd: RawFd) -> bool {
    const NFS: i64 = 0x6969;
    const TMPFS: i64 = 0x0102_1994;
    const FUSE: i64 = 0x6573_5546;
    const SMB: i64 = 0x517B;
    const SMB2: i64 = 0xFE53_4D42;
    const CIFS: i64 = 0xFF53_4D42;
    const NINEP: i64 = 0x0102_1997;
    const CEPH: i64 = 0x00C3_6400;

    let mut buf = std::mem::MaybeUninit::<libc::statfs>::zeroed();

    // SAFETY: `buf` is large enough for a `statfs`.
    if unsafe { libc::fstatfs(fd, buf.as_mut_ptr()) } != 0 {
        return true;
    }

    // SAFETY: the call succeeded.
    let magic = i64::from(unsafe { buf.assume_init() }.f_type as u32);

    [NFS, TMPFS, FUSE, SMB, SMB2, CIFS, NINEP, CEPH].contains(&magic)
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::fs::at::{
        open_dir_path,
        test::{ALL, fixture, same},
    };
    use std::{
        collections::BTreeSet,
        ffi::CString,
        fs::{self, File},
        os::{fd::AsRawFd, unix::fs::symlink},
    };

    #[test]
    fn fstatat_fallback_matches_statx() {
        let dir = fixture();
        let fd = open_dir_path(dir.path(), true).unwrap();

        for name in ["file", "dir", "link", "dangling"] {
            let c = CString::new(name).unwrap();

            for flags in [0, libc::AT_SYMLINK_NOFOLLOW] {
                match (
                    statx(fd.as_raw_fd(), &c, flags, ALL),
                    fstatat(fd.as_raw_fd(), &c, flags, ALL),
                ) {
                    (Ok(a), Ok(b)) => assert!(same(&a, &b), "{name} {flags}"),
                    (Err(a), Err(b)) => assert_eq!(a.raw_os_error(), b.raw_os_error()),
                    (a, b) => panic!("{name}: {a:?} vs {b:?}"),
                }
            }
        }
    }

    #[test]
    fn getdents_lists_what_read_dir_lists() {
        let dir = tempfile::tempdir().unwrap();

        // More entries than fit in one small buffer, so the buffer is refilled.
        for i in 0..300 {
            File::create(dir.path().join(format!("entry-with-a-longer-name-{i}"))).unwrap();
        }
        fs::create_dir(dir.path().join("sub")).unwrap();
        symlink("sub", dir.path().join("link")).unwrap();

        let fd = open_dir_path(dir.path(), true).unwrap();
        let mut buf = vec![0_u8; 1024];
        let mut got = BTreeSet::new();

        loop {
            let n = getdents(fd.as_raw_fd(), &mut buf).unwrap();
            if n == 0 {
                break;
            }
            let ended = for_each_dirent(&buf, n, |entry| {
                got.insert((entry.name.to_vec(), entry.kind));
            });
            if ended {
                assert_eq!(getdents(fd.as_raw_fd(), &mut buf).unwrap(), 0);
                break;
            }
        }

        got.retain(|(name, _)| name != b"." && name != b"..");

        let want: BTreeSet<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let kind = Kind::from(e.file_type().unwrap());
                (e.file_name().into_encoded_bytes(), Some(kind))
            })
            .collect();

        assert_eq!(want.len(), 302);
        assert_eq!(got, want);
    }

    #[test]
    fn dirent_parser_stops_at_malformed_records() {
        // A record of 24 bytes holding the name "ab", then one with a length that overruns the
        // buffer.
        let mut buf = vec![0_u8; 24];
        buf[0] = 7;
        buf[16..18].copy_from_slice(&24_u16.to_ne_bytes());
        buf[18] = 8;
        buf[19..21].copy_from_slice(b"ab");
        buf.extend_from_slice(&[0; 16]);
        buf.extend_from_slice(&200_u16.to_ne_bytes());
        buf.extend_from_slice(&[8, b'x', 0, 0, 0]);

        let mut names = vec![];
        for_each_dirent(&buf, buf.len(), |e| {
            names.push((e.ino, e.kind, e.name.to_vec()));
        });
        assert_eq!(names, [(7, Some(Kind::File), b"ab".to_vec())]);

        // Lengths past the buffer are clamped, and an empty buffer has no entries.
        for_each_dirent(&buf, usize::MAX, |_| {});
        for_each_dirent(&[], 0, |_| panic!("no entries"));
    }
}
