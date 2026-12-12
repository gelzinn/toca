//! The mount table, from `/proc/self/mountinfo`: which drive a path is on, and its filesystem.
//! Reading it reads nothing from the drives themselves.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::places::{decode_escapes, path_from_bytes};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mount {
    pub point: PathBuf,
    pub source: String,
    pub fs_type: String,
    /// Mounted to be read only.
    pub read_only: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Table(Vec<Mount>);

/// The mount table as the kernel writes it, or the made-up one in the file `TOCA_MOUNTINFO`
/// names, which tests list their own drives with.
pub(crate) fn mountinfo() -> String {
    let file = std::env::var_os("TOCA_MOUNTINFO").map_or_else(|| PathBuf::from("/proc/self/mountinfo"), PathBuf::from);
    fs::read_to_string(file).unwrap_or_default()
}

/// rclone's mounts of cloud accounts.
pub(crate) fn is_cloud(fs_type: &str) -> bool {
    fs_type == "fuse.rclone"
}

impl Table {
    pub fn read() -> Self {
        Self::parse(&mountinfo())
    }

    /// The cloud accounts mounted, by where.
    pub fn cloud(&self) -> impl Iterator<Item = &Mount> {
        self.0.iter().filter(|mount| is_cloud(&mount.fs_type))
    }

    pub fn parse(mountinfo: &str) -> Self {
        let mounts = mountinfo
            .lines()
            .filter_map(|line| {
                let (mount, rest) = line.split_once(" - ")?;
                let mut fields = mount.split(' ').skip(4);
                let point = fields.next()?;
                let read_only = fields.next()?.split(',').any(|option| option == "ro");
                let mut rest = rest.split(' ');
                let fs_type = rest.next()?;
                let source = rest.next()?;
                Some(Mount {
                    point: path_from_bytes(decode_escapes(point, b'\\', 3, 8)),
                    source: String::from_utf8_lossy(&decode_escapes(source, b'\\', 3, 8)).into_owned(),
                    fs_type: fs_type.to_string(),
                    read_only,
                })
            })
            .collect();
        Self(mounts)
    }

    /// The mount `path` is on: the deepest mount point above it, and of mounts on the same
    /// point, the last, which covers the others. `path` is taken as it is, without resolving
    /// links in it.
    pub fn at(&self, path: &Path) -> Option<&Mount> {
        let mut found: Option<&Mount> = None;
        for mount in &self.0 {
            let deeper = found.is_none_or(|f| mount.point.components().count() >= f.point.components().count());
            if path.starts_with(&mount.point) && deeper {
                found = Some(mount);
            }
        }
        found
    }

    /// Where the drive at `source` (a device, as `/dev/sda1`) is mounted, the first of its mount
    /// points when it has several.
    pub fn point_of(&self, source: &Path) -> Option<&Path> {
        self.0.iter().find(|mount| Path::new(&mount.source) == source).map(|mount| mount.point.as_path())
    }

    /// Whether any NTFS drive is mounted: without one, nothing carries Windows' attributes.
    pub fn has_ntfs(&self) -> bool {
        self.0.iter().any(|mount| is_ntfs(&mount.fs_type))
    }

    /// Where NTFS drives are mounted.
    pub fn ntfs_points(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().filter(|mount| is_ntfs(&mount.fs_type)).map(|mount| mount.point.as_path())
    }

    /// Whether `path` is on an NTFS drive.
    pub fn on_ntfs(&self, path: &Path) -> bool {
        self.has_ntfs() && self.at(path).is_some_and(|mount| is_ntfs(&mount.fs_type))
    }
}

/// The kernel's driver and ntfs-3g's. ntfs-3g mounts through FUSE as `fuseblk`, a name other
/// FUSE drivers for block devices share; asking one of those for an NTFS attribute only finds
/// none.
pub(crate) fn is_ntfs(fs_type: &str) -> bool {
    matches!(fs_type, "ntfs" | "ntfs3" | "fuseblk")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 254:0 / / rw,relatime shared:1 - btrfs /dev/mapper/root rw
40 22 254:0 /@home /home rw,relatime shared:2 - btrfs /dev/mapper/root rw
61 22 8:34 / /run/media/me/My\\040Disk rw,relatime shared:3 - ntfs3 /dev/sdc2 rw
62 61 0:60 / /run/media/me/My\\040Disk/inside rw,relatime shared:4 - tmpfs tmpfs rw
63 22 8:49 / /run/media/me/Old rw,relatime shared:5 - fuseblk /dev/sdd1 rw
64 22 0:91 / /run/user/1000/toca/cloud/Google\\040Drive ro,nosuid,nodev - fuse.rclone gdrive: ro,user_id=1000";

    #[test]
    fn knows_a_mount_that_reads_only() {
        let table = Table::parse(MOUNTINFO);
        let drive = table.cloud().next().unwrap();
        assert_eq!(drive.point, Path::new("/run/user/1000/toca/cloud/Google Drive"));
        assert!(drive.read_only);
        assert!(!table.at(Path::new("/home/me")).unwrap().read_only);
    }

    #[test]
    fn finds_the_mount_behind_a_path() {
        let table = Table::parse(MOUNTINFO);
        let at = |path: &str| table.at(Path::new(path)).map(|m| (m.source.as_str(), m.fs_type.as_str()));
        assert_eq!(at("/home/me/www"), Some(("/dev/mapper/root", "btrfs")));
        assert_eq!(at("/run/media/me/My Disk/films"), Some(("/dev/sdc2", "ntfs3")), "escaped spaces");
        assert_eq!(at("/run/media/me/My Disk/inside/x"), Some(("tmpfs", "tmpfs")), "the deeper mount");
        assert_eq!(at("/run/media/me/My Diskette"), Some(("/dev/mapper/root", "btrfs")), "whole names only");
    }

    #[test]
    fn knows_ntfs_drives() {
        let table = Table::parse(MOUNTINFO);
        assert!(table.on_ntfs(Path::new("/run/media/me/My Disk")));
        assert!(table.on_ntfs(Path::new("/run/media/me/My Disk/$RECYCLE.BIN")));
        assert!(table.on_ntfs(Path::new("/run/media/me/Old/Windows")), "ntfs-3g");
        assert!(!table.on_ntfs(Path::new("/run/media/me/My Disk/inside/x")));
        assert!(!table.on_ntfs(Path::new("/home/me")));
        assert!(!Table::parse(&MOUNTINFO.lines().take(2).collect::<Vec<_>>().join("\n")).has_ntfs());
    }
}
