//! Volumes outside Windows: the root, disks and servers that are mounted.

use super::{Drive, DriveKind};
use crate::PathKey;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// File systems of servers. Asking one for its space can hang.
const NETWORK: &[&str] = &["nfs", "nfs4", "cifs", "smb", "smb3", "smbfs", "afpfs", "webdav", "davfs", "fuse.sshfs", "9p"];

/// A mounted file system, as the system lists it.
#[derive(Debug, PartialEq)]
pub(crate) struct Mount {
    pub path: PathBuf,
    pub fs: String,
    /// The device, or for a server what it shares, such as `//host/share`.
    pub source: String,
}

/// Where outside the root a user's own disks and servers are mounted.
fn is_users(mount: &Mount) -> bool {
    let p = &mount.path;
    let under = |root: &str| p.starts_with(root) && p != Path::new(root);
    under("/Volumes") || under("/media") || under("/run/media") || under("/mnt") || is_network(&mount.fs)
}

/// Where Finder and the desktop's own volume manager (udisks) mount the
/// disks that the user can eject. What is under /mnt the system mounted.
fn is_ejectable(path: &Path) -> bool {
    ["/Volumes", "/media", "/run/media"].iter().any(|root| path.starts_with(root) && path != Path::new(root))
}

fn is_network(fs: &str) -> bool {
    NETWORK.contains(&fs)
}

/// The root first, then the rest by path.
pub(crate) fn drives_from(mounts: Vec<Mount>) -> Vec<Drive> {
    let mut chosen: Vec<Mount> = mounts.into_iter().filter(is_users).collect();
    chosen.sort_by(|a, b| a.path.cmp(&b.path));
    chosen.dedup_by(|a, b| a.path == b.path);
    let root = Mount { path: "/".into(), fs: String::new(), source: String::new() };
    std::iter::once(root).chain(chosen).map(drive).collect()
}

fn drive(mount: Mount) -> Drive {
    let network = is_network(&mount.fs);
    let (total, free) = if network { None } else { disk_space(&mount.path) }.unzip();
    let label = if mount.path == Path::new("/") {
        String::new()
    } else {
        mount.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    };
    let kind = if network {
        DriveKind::Network
    } else if is_ejectable(&mount.path) {
        DriveKind::Removable
    } else {
        DriveKind::Fixed
    };
    Drive { path: PathKey(mount.path), label, total, free, empty: false, kind }
}

/// Where a shared folder is mounted, if it is: by the system's own SMB
/// client, as Finder and `mount -t cifs` do.
pub(crate) fn share_mount(share: &crate::network::Share) -> Option<PathBuf> {
    mounts().into_iter().find(|m| matches!(m.fs.as_str(), "smbfs" | "cifs" | "smb3") && share.is_source(&m.source)).map(|m| m.path)
}

/// The size and free space of the volume holding `path`, in bytes.
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    let name = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(name.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let unit = stat.f_frsize as u64;
    Some((stat.f_blocks as u64 * unit, stat.f_bavail as u64 * unit))
}

/// `/proc/self/mounts`: device, mount point, type, ...; spaces in the path
/// are written as `\040`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn parse_proc_mounts(text: &str) -> Vec<Mount> {
    let unescape = |s: &str| {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
                out.push(u8::from_str_radix(&s[i + 1..i + 4], 8).unwrap_or(b'?'));
                i += 4;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        PathBuf::from(std::ffi::OsStr::from_bytes(&out))
    };
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let (device, path, fs) = (fields.next()?, fields.next()?, fields.next()?);
            Some(Mount { path: unescape(path), fs: fs.to_owned(), source: unescape(device).to_string_lossy().into_owned() })
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub(crate) fn mounts() -> Vec<Mount> {
    std::fs::read_to_string("/proc/self/mounts").map(|t| parse_proc_mounts(&t)).unwrap_or_default()
}

/// Without waiting on servers for fresh numbers.
#[cfg(target_os = "macos")]
pub(crate) fn mounts() -> Vec<Mount> {
    use std::ffi::CStr;
    let mut list: *mut libc::statfs = std::ptr::null_mut();
    let count = unsafe { libc::getmntinfo(&mut list, libc::MNT_NOWAIT) };
    if count <= 0 || list.is_null() {
        return Vec::new();
    }
    // The system owns the list, which stays valid until the next call here.
    let all = unsafe { std::slice::from_raw_parts(list, count as usize) };
    all.iter()
        .filter(|m| m.f_flags & libc::MNT_DONTBROWSE as u32 == 0)
        .map(|m| {
            let path = unsafe { CStr::from_ptr(m.f_mntonname.as_ptr()) };
            let fs = unsafe { CStr::from_ptr(m.f_fstypename.as_ptr()) }.to_string_lossy().into_owned();
            let source = unsafe { CStr::from_ptr(m.f_mntfromname.as_ptr()) }.to_string_lossy().into_owned();
            Mount { path: PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())), fs, source }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_mounts_keep_disks_and_servers_only() {
        let text = "\
/dev/sda2 / ext4 rw,relatime 0 0
proc /proc proc rw 0 0
tmpfs /run tmpfs rw 0 0
/dev/sdb1 /run/media/kim/My\\040Disk vfat rw 0 0
/dev/sdc1 /mnt/backup xfs rw 0 0
nas:/export/home /home/kim nfs4 rw 0 0
//srv/share /srv/share cifs rw 0 0
/dev/loop0 /snap/core/1 squashfs ro 0 0
";
        let drives = drives_from(parse_proc_mounts(text));
        let paths: Vec<_> = drives.iter().map(|d| d.path.0.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, ["/", "/home/kim", "/mnt/backup", "/run/media/kim/My Disk", "/srv/share"]);
        let labels: Vec<_> = drives.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, ["", "kim", "backup", "My Disk", "share"]);
        assert_eq!(drives[1].kind, DriveKind::Network);
        assert_eq!(drives[1].total, None, "servers are never asked");
        assert_eq!(drives[2].kind, DriveKind::Fixed);
        assert_eq!(drives[3].kind, DriveKind::Removable);
        let shares = parse_proc_mounts(text);
        assert_eq!(shares[6].source, "//srv/share");
        assert_eq!(shares[3].source, "/dev/sdb1");
    }

    #[test]
    fn the_root_has_its_space_and_comes_first() {
        let drives = drives_from(mounts());
        assert_eq!(drives[0].path.0, Path::new("/"));
        let (total, free) = (drives[0].total.unwrap(), drives[0].free.unwrap());
        assert!(total > 0 && free <= total);
    }
}
