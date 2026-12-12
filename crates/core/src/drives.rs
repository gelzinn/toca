//! The drives the Computer view lists, and how full each one is.

use std::{
    collections::HashMap,
    fs, io,
    os::fd::AsFd,
    path::{Path, PathBuf},
};

use crate::places::{decode_escapes, path_from_bytes};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub name: String,
    /// The filesystem's own label, when it has one ("omarchy-ssd").
    pub label: Option<String>,
    pub mount: PathBuf,
    pub fs_type: String,
    /// The drive the system runs from, mounted at `/`.
    pub system: bool,
    /// On a USB bus or a card reader, or marked removable: a drive that can be unplugged.
    pub external: bool,
    pub space: Option<Space>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub used: u64,
    /// What the user can still write. Less than `total - used` on filesystems that keep a
    /// reserve for root.
    pub free: u64,
}

impl Space {
    /// How full the drive is, from 0 to 1, as `df` counts it: the reserve isn't usable space.
    pub fn fraction(&self) -> f32 {
        let usable = self.used + self.free;
        if usable == 0 { 0. } else { self.used as f32 / usable as f32 }
    }
}

/// One mount from mountinfo that the view lists.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mount {
    device_id: String,
    mount: PathBuf,
    fs_type: String,
    source: String,
}

/// The mounted drives, the system drive first. Reads mountinfo and the drives' labels, and asks
/// each drive how full it is, which can block on a slow or gone drive: call it off the UI thread.
pub fn load() -> Vec<Drive> {
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let user = std::env::var("USER").unwrap_or_default();
    let labels = labels();
    parse(&mountinfo, &user)
        .into_iter()
        .map(|mount| {
            let system = mount.mount == Path::new("/");
            let external = !system && is_removable(Path::new(&mount.source));
            let label = fs::canonicalize(&mount.source).ok().and_then(|dev| labels.get(&dev).cloned());
            let name = match mount.mount.as_os_str().as_encoded_bytes() {
                b"/" => "File System".to_string(),
                b"/home" => "Home".to_string(),
                _ => mount.mount.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            };
            Drive {
                name,
                label,
                space: space(&mount.mount).ok(),
                fs_type: mount.fs_type,
                mount: mount.mount,
                system,
                external,
            }
        })
        .collect()
}

/// Whether the device behind `source` can be unplugged. A disk mounted under the media folder
/// isn't necessarily one: udisks mounts internal disks there too. The bus it hangs from says.
fn is_removable(source: &Path) -> bool {
    let Some(name) = fs::canonicalize(source).ok().and_then(|dev| dev.file_name().map(ToOwned::to_owned)) else {
        return false;
    };
    let Ok(sys) = fs::canonicalize(Path::new("/sys/class/block").join(name)) else { return false };
    let on_removable_bus = sys.components().any(|part| {
        let part = part.as_os_str().to_string_lossy();
        part.starts_with("usb") || part.starts_with("mmc")
    });
    // The flag is on the disk; for a partition that's the folder above it.
    let flagged = [sys.as_path(), sys.parent().unwrap_or(&sys)]
        .iter()
        .any(|dir| fs::read_to_string(dir.join("removable")).is_ok_and(|v| v.trim() == "1"));
    on_removable_bus || flagged
}

fn space(path: &Path) -> io::Result<Space> {
    let stat = rustix::fs::statvfs(path)?;
    let unit = stat.f_frsize.max(1);
    Ok(Space {
        total: stat.f_blocks * unit,
        used: stat.f_blocks.saturating_sub(stat.f_bfree) * unit,
        free: stat.f_bavail * unit,
    })
}

/// The filesystem labels udev publishes, keyed by the device each one names.
fn labels() -> HashMap<PathBuf, String> {
    let Ok(dir) = fs::read_dir("/dev/disk/by-label") else { return HashMap::new() };
    dir.flatten()
        .filter_map(|link| {
            let device = fs::canonicalize(link.path()).ok()?;
            let label = decode_udev(&link.file_name().to_string_lossy());
            Some((device, label))
        })
        .collect()
}

/// udev writes a label's spaces and slashes as `\x20` and `\x2f`.
fn decode_udev(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && bytes.get(i + 1) == Some(&b'x')
            && let Some(byte) = name.get(i + 2..i + 4).and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The root, a separate `/home`, and what the user mounted (under their media folder, `/media`
/// or `/mnt`), each device once: btrfs subvolumes mounted at `/`, `/home` and elsewhere are one
/// drive, listed where it's mounted highest.
fn parse(mountinfo: &str, user: &str) -> Vec<Mount> {
    let media = PathBuf::from(format!("/run/media/{user}"));
    let mut mounts: Vec<Mount> = mountinfo
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            let mount = path_from_bytes(decode_escapes(fields.get(4)?, b'\\', 3, 8));
            // The fields after the optional ones, past the "-": type, source, options.
            let dash = fields.iter().position(|f| *f == "-")?;
            let fs_type = fields.get(dash + 1)?.to_string();
            let source = fields.get(dash + 2)?.to_string();
            let listed = mount == Path::new("/")
                || mount == Path::new("/home")
                || (!user.is_empty() && mount.starts_with(&media) && mount != media)
                || mount.starts_with("/media/")
                || mount.starts_with("/mnt/");
            listed.then(|| Mount { device_id: fields[2].to_string(), mount, fs_type, source })
        })
        .collect();
    mounts.sort_by_key(|m| (m.mount != Path::new("/"), m.mount.components().count()));
    let mut seen = std::collections::HashSet::new();
    mounts.retain(|m| seen.insert(m.device_id.clone()));
    mounts
}

/// Blocks until the mount table changes: a drive plugged in and mounted, or unmounted. The
/// kernel signals it on mountinfo, so this waits on an event rather than polling.
pub fn wait_for_mount_change(mountinfo: &fs::File) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    let fd = mountinfo.as_fd();
    loop {
        let mut fds = [PollFd::new(&fd, PollFlags::PRI)];
        match poll(&mut fds, None) {
            Ok(_) => return Ok(()),
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

/// How a filesystem type reads to someone who isn't reading `mount` output.
pub fn describe_fs(fs_type: &str) -> String {
    match fs_type {
        fs_type if crate::mounts::is_ntfs(fs_type) => "NTFS".into(),
        "vfat" => "FAT32".into(),
        "exfat" => "exFAT".into(),
        "btrfs" => "Btrfs".into(),
        "xfs" => "XFS".into(),
        "nfs" | "nfs4" => "NFS".into(),
        "cifs" | "smb3" => "SMB".into(),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_entry_per_device_root_first() {
        let info = "40 1 0:32 /home /home rw - btrfs /dev/mapper/root rw\n\
                    36 1 0:32 /@ / rw shared:1 - btrfs /dev/mapper/root rw\n\
                    41 36 0:32 /work /work rw - btrfs /dev/mapper/root rw\n\
                    91 36 259:1 / /boot rw - vfat /dev/nvme1n1p1 rw\n\
                    90 36 8:34 / /run/media/u/My\\040HD rw shared:5 - ntfs3 /dev/sdc2 rw\n\
                    92 36 8:36 / /mnt/backup rw - ext4 /dev/sdd1 rw\n\
                    93 36 0:50 / /run/media/u rw - tmpfs tmpfs rw\n";
        let got: Vec<_> = parse(info, "u").into_iter().map(|m| (m.mount, m.fs_type)).collect();
        assert_eq!(
            got,
            [
                (PathBuf::from("/"), "btrfs".to_string()),
                (PathBuf::from("/mnt/backup"), "ext4".to_string()),
                (PathBuf::from("/run/media/u/My HD"), "ntfs3".to_string()),
            ]
        );
    }

    #[test]
    fn separate_home_is_its_own_drive() {
        let info = "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n40 36 8:2 / /home rw - ext4 /dev/sda2 rw\n";
        let got: Vec<_> = parse(info, "u").into_iter().map(|m| m.mount).collect();
        assert_eq!(got, [PathBuf::from("/"), PathBuf::from("/home")]);
    }

    #[test]
    fn udev_labels_decode() {
        assert_eq!(decode_udev("NVME\\x20Kingston"), "NVME Kingston");
        assert_eq!(decode_udev("a\\x2fb\\xzz"), "a/b\\xzz");
    }

    #[test]
    fn fraction_ignores_the_root_reserve() {
        let space = Space { total: 100, used: 45, free: 45 };
        assert_eq!(space.fraction(), 0.5);
        assert_eq!(Space { total: 0, used: 0, free: 0 }.fraction(), 0.);
    }

    /// A mount table that isn't changing must keep the watcher asleep: a poll that returned
    /// at once would spin a core and reload the drives over and over.
    #[test]
    fn waiting_blocks_until_a_change() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mountinfo = fs::File::open("/proc/self/mountinfo").unwrap();
            let _ = wait_for_mount_change(&mountinfo);
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_millis(400)).is_err());
    }

    #[test]
    fn root_has_space() {
        let space = space(Path::new("/")).unwrap();
        assert!(space.total > 0 && space.used <= space.total);
    }
}
