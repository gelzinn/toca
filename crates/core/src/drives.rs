//! The drives the Computer view lists, and how full each one is.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs,
    io::{self, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use serde::Deserialize;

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

impl Drive {
    /// A cloud account, mounted through rclone.
    pub fn is_cloud(&self) -> bool {
        crate::mounts::is_cloud(&self.fs_type)
    }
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

/// The mounted drives, the system drive first, from mountinfo and the drives' labels, without
/// their space: the drives themselves aren't asked anything, so one that doesn't answer can't
/// hold up the list. [`measure`] asks each how full it is.
pub fn load() -> Vec<Drive> {
    let mountinfo = crate::mounts::mountinfo();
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
            Drive { name, label, space: None, fs_type: mount.fs_type, mount: mount.mount, system, external }
        })
        .collect()
}

/// Whether the device behind `source` can be unplugged. A disk mounted under the media folder
/// isn't necessarily one: udisks mounts internal disks there too. The bus it hangs from says.
pub(crate) fn is_removable(source: &Path) -> bool {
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

/// What asking a drive how full it is came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measured {
    Space(Space),
    /// It said it couldn't: a mount whose program has gone, a share that's offline.
    Failed,
    /// No answer in time, or it's still on an earlier ask.
    Slow,
}

/// A drive's answer, once it comes, for everyone waiting on it.
type Answer = Arc<(Mutex<Option<Measured>>, Condvar)>;

/// The drives being asked how full they are, so one that doesn't answer is waited on by one
/// thread, however often it's asked.
static ASKING: LazyLock<Mutex<HashMap<PathBuf, Answer>>> = LazyLock::new(Default::default);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How full the drive mounted at `mount` is, asked on a thread of its own and waited for up to
/// `patience`. A cloud account the service is holding back, or a network share that's gone, can
/// keep the call waiting for minutes; then it holds up nothing but that thread. Asked again
/// meanwhile, the drive isn't asked twice: the later ask waits on the same answer.
pub fn measure(mount: &Path, patience: Duration) -> Measured {
    measure_with(mount, patience, space)
}

fn measure_with(mount: &Path, patience: Duration, ask: fn(&Path) -> io::Result<Space>) -> Measured {
    let (answer, first) = {
        let mut asking = locked(&ASKING);
        match asking.get(mount) {
            Some(answer) => (answer.clone(), false),
            None => {
                let answer = Answer::default();
                asking.insert(mount.to_path_buf(), answer.clone());
                (answer, true)
            }
        }
    };
    if first {
        let (path, told) = (mount.to_path_buf(), answer.clone());
        let spawned = thread::Builder::new().name("toca-statfs".into()).spawn(move || {
            let measured = ask(&path).map_or(Measured::Failed, Measured::Space);
            *locked(&told.0) = Some(measured);
            told.1.notify_all();
            locked(&ASKING).remove(&path);
        });
        if spawned.is_err() {
            locked(&ASKING).remove(mount);
            return Measured::Failed;
        }
    }
    let (slot, ready) = &*answer;
    let waited = ready.wait_timeout_while(locked(slot), patience, |measured| measured.is_none());
    let (measured, _) = waited.unwrap_or_else(PoisonError::into_inner);
    measured.unwrap_or(Measured::Slow)
}

pub(crate) fn space(path: &Path) -> io::Result<Space> {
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
                || crate::mounts::is_cloud(&fs_type)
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

/// A drive with a filesystem that isn't mounted, which the sidebar lists to mount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unmounted {
    /// The block device, as `/dev/sda1`.
    pub device: PathBuf,
    pub label: String,
    /// What names it while it isn't mounted, to hide it by: its filesystem's UUID, or the
    /// device when it has none.
    pub key: OsString,
    pub fs_type: String,
    pub size: u64,
    /// Encrypted (LUKS, BitLocker): it's unlocked with its passphrase before it's mounted.
    pub locked: bool,
}

/// Filesystems a drive is mounted with to read and write files on it; not swap, encrypted
/// containers, or the members of an array.
const MOUNTABLE: [&str; 15] = [
    "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "bcachefs", "ntfs", "ntfs3", "exfat", "vfat", "hfsplus", "iso9660",
    "udf", "jfs",
];

/// Encrypted containers udisks unlocks, as blkid names them, each holding a filesystem.
const ENCRYPTED: [&str; 2] = ["crypto_LUKS", "BitLocker"];

/// Partition types that hold a system's own workings rather than files: EFI, Microsoft's
/// reserved and recovery partitions, and BIOS boot, as GPT and MBR write them.
const SYSTEM_PARTITIONS: [&str; 6] = [
    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
    "e3c9e316-0b5c-4db8-817d-f92df00215ae",
    "de94bba4-06d1-4d40-a16a-bfd50179d6ac",
    "21686148-6449-6e6f-744e-656564454649",
    "0xef",
    "0x27",
];

/// Names partitioning tools give every partition, which say nothing about one.
const GENERIC_NAMES: [&str; 3] = ["Basic data partition", "Microsoft basic data", "Linux filesystem"];

#[derive(Deserialize)]
struct Lsblk {
    blockdevices: Vec<Block>,
}

#[derive(Deserialize)]
struct Block {
    path: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    fstype: Option<String>,
    parttype: Option<String>,
    label: Option<String>,
    partlabel: Option<String>,
    uuid: Option<String>,
    size: Option<u64>,
    /// The kernel's name for the device this one sits on, as `sdb1` for an unlocked container.
    pkname: Option<String>,
    #[serde(default)]
    mountpoints: Vec<Option<String>>,
}

/// The drives with a filesystem that aren't mounted, as udev knows them; nothing is read from
/// the drives.
pub fn unmounted() -> Vec<Unmounted> {
    let output = Command::new("lsblk")
        .args(["--json", "--list", "--bytes", "--output"])
        .arg("PATH,TYPE,FSTYPE,PARTTYPE,LABEL,PARTLABEL,UUID,SIZE,PKNAME,MOUNTPOINTS")
        .output();
    match output {
        Ok(output) if output.status.success() => parse_lsblk(&String::from_utf8_lossy(&output.stdout)),
        _ => Vec::new(),
    }
}

fn parse_lsblk(json: &str) -> Vec<Unmounted> {
    let Ok(lsblk) = serde_json::from_str::<Lsblk>(json) else { return Vec::new() };
    // Containers already unlocked: their filesystem is listed as a device of its own, and the
    // system's own encrypted root is one of them.
    let unlocked: HashSet<String> = (lsblk.blockdevices.iter())
        .filter(|block| block.kind.as_deref() == Some("crypt"))
        .filter_map(|block| block.pkname.clone())
        .collect();
    lsblk
        .blockdevices
        .into_iter()
        .filter_map(|block| {
            let device = block.path?;
            let fs_type = block
                .fstype
                .filter(|fs_type| MOUNTABLE.contains(&fs_type.as_str()) || ENCRYPTED.contains(&fs_type.as_str()))?;
            let locked = ENCRYPTED.contains(&fs_type.as_str());
            let name = Path::new(&device).file_name().map(|name| name.to_string_lossy().into_owned());
            if locked && name.is_some_and(|name| unlocked.contains(&name)) {
                return None;
            }
            let mounted = block.mountpoints.iter().flatten().any(|point| !point.is_empty());
            let system = block.parttype.is_some_and(|kind| SYSTEM_PARTITIONS.contains(&kind.to_lowercase().as_str()));
            if mounted || system || block.kind.as_deref() == Some("loop") {
                return None;
            }
            let size = block.size.unwrap_or(0);
            let named = |name: &Option<String>| name.clone().filter(|name| !name.trim().is_empty());
            let label = named(&block.label)
                .or_else(|| named(&block.partlabel).filter(|name| !GENERIC_NAMES.contains(&name.as_str())))
                .unwrap_or_else(|| format!("{} Drive", crate::fmt::size(size)));
            let key = block.uuid.filter(|uuid| !uuid.is_empty()).unwrap_or_else(|| device.clone()).into();
            Some(Unmounted { device: device.into(), label, key, fs_type, size, locked })
        })
        .collect()
}

/// What mounts a drive: udisks, as the desktop does, which asks for a password through the
/// desktop's prompt when the drive isn't one a user may mount freely.
pub fn mount_command(device: &Path) -> Command {
    let mut command = Command::new("udisksctl");
    command.args(["mount", "--block-device"]).arg(device);
    command
}

/// Why an encrypted drive didn't unlock.
#[derive(Debug, PartialEq, Eq)]
pub enum UnlockError {
    /// The passphrase or recovery key given doesn't open it.
    WrongPassphrase,
    /// Anything else, in words: no udisks, the desktop refused, a kind it can't open.
    Failed(String),
}

/// Unlocks the encrypted drive at `device` with `passphrase` through udisks, and returns the
/// device its filesystem shows up as, to be mounted. The passphrase goes on udisksctl's
/// standard input, read as a key file byte for byte, never on its command line.
pub fn unlock(device: &Path, passphrase: &str) -> Result<PathBuf, UnlockError> {
    let mut child = Command::new("udisksctl")
        .args(["unlock", "--block-device"])
        .arg(device)
        .args(["--key-file", "/dev/stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => UnlockError::Failed("udisksctl isn't installed".into()),
            _ => UnlockError::Failed(error.to_string()),
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        // Closing it is the end of the key; a failed write shows up as udisks' own error.
        stdin.write_all(passphrase.as_bytes()).ok();
    }
    let output = child.wait_with_output().map_err(|error| UnlockError::Failed(error.to_string()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(unlock_failure(&stderr));
    }
    unlocked_as(&stdout).ok_or_else(|| UnlockError::Failed("udisks didn't say where it unlocked it".into()))
}

/// The device udisksctl says it unlocked a drive as: "Unlocked /dev/sdb1 as /dev/dm-3."
fn unlocked_as(stdout: &str) -> Option<PathBuf> {
    let line = stdout.lines().find(|line| line.starts_with("Unlocked "))?;
    let device = line.rsplit(" as ").next()?.trim().trim_end_matches('.');
    device.starts_with("/dev/").then(|| device.into())
}

/// A wrong passphrase, told from the rest by what cryptsetup answers through udisks:
/// "Failed to activate device: Operation not permitted", or a key that wasn't accepted.
fn unlock_failure(stderr: &str) -> UnlockError {
    let lower = stderr.to_lowercase();
    let wrong = ["operation not permitted", "no key available", "incorrect passphrase", "wrong passphrase"];
    if wrong.iter().any(|sign| lower.contains(sign)) {
        UnlockError::WrongPassphrase
    } else {
        UnlockError::Failed(failure(stderr))
    }
}

/// What locks the encrypted drive behind the filesystem mounted at `point` again, once it's
/// unmounted: none when it's no unlocked container's filesystem. Asked before unmounting, while
/// the mount still says which device it is.
pub fn lock_after_unmount(point: &Path) -> Option<Command> {
    let table = crate::mounts::Table::read();
    let mount = table.at(point).filter(|mount| mount.point == point)?;
    let device = fs::canonicalize(&mount.source).ok()?;
    let backing = encrypted_backing(Path::new("/sys/class/block"), &device)?;
    let mut command = Command::new("udisksctl");
    command.args(["lock", "--block-device"]).arg(backing);
    Some(command)
}

/// The encrypted device a device-mapper device like `/dev/dm-3` unlocks, from sysfs (`blocks`
/// is `/sys/class/block`): device-mapper names what cryptsetup makes `CRYPT-…`, and the device
/// underneath is its one slave.
fn encrypted_backing(blocks: &Path, device: &Path) -> Option<PathBuf> {
    let name = device.file_name()?;
    let dm = blocks.join(name);
    let uuid = fs::read_to_string(dm.join("dm/uuid")).ok()?;
    if !uuid.starts_with("CRYPT-") {
        return None;
    }
    let mut slaves = fs::read_dir(dm.join("slaves")).ok()?.flatten();
    let slave = slaves.next()?.file_name();
    slaves.next().is_none().then(|| Path::new("/dev").join(slave))
}

/// Where the drive at `device` is mounted now, once a mount has finished.
pub fn mounted_at(device: &Path) -> Option<PathBuf> {
    crate::mounts::Table::read().point_of(device).map(Path::to_path_buf)
}

/// What unmounts the drive mounted at `point`: udisks for a device, as it was likely mounted
/// with, and `umount` for anything else, such as a network share.
pub fn unmount_command(point: &Path) -> Command {
    let table = crate::mounts::Table::read();
    let mount = table.at(point).filter(|mount| mount.point == point);
    unmount_args(point, mount.map(|mount| (mount.source.as_str(), mount.fs_type.as_str())))
}

/// udisks for a device; FUSE's own unmounter for what a user mounted through FUSE, such as a
/// cloud account, which `umount` would only unmount for root; `umount` for the rest.
fn unmount_args(point: &Path, mount: Option<(&str, &str)>) -> Command {
    match mount {
        Some((device, _)) if device.starts_with("/dev/") => {
            let mut command = Command::new("udisksctl");
            command.args(["unmount", "--block-device", device]);
            command
        }
        Some((_, fs_type)) if fs_type.starts_with("fuse.") => {
            let mut command = Command::new("fusermount3");
            command.arg("-u").arg(point);
            command
        }
        _ => {
            let mut command = Command::new("umount");
            command.arg(point);
            command
        }
    }
}

/// What went wrong, from what `udisksctl` or `umount` printed: its last line carries D-Bus's
/// names and the device before the reason, as "Error unmounting /dev/sdc2: target is busy".
pub fn failure(stderr: &str) -> String {
    let line = stderr.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or("it failed");
    let reason = line.rsplit(": ").next().unwrap_or(line).trim_end_matches('.');
    let mut reason = reason.to_string();
    if let Some(first) = reason.get(..1) {
        reason.replace_range(..1, &first.to_uppercase());
    }
    reason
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
        "crypto_LUKS" => "LUKS".into(),
        "cifs" | "smb3" => "SMB".into(),
        fs_type if crate::mounts::is_cloud(fs_type) => "Cloud".into(),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACE: Space = Space { total: 100, used: 40, free: 60 };

    fn quick(_: &Path) -> io::Result<Space> {
        Ok(SPACE)
    }

    fn stuck(_: &Path) -> io::Result<Space> {
        thread::sleep(Duration::from_millis(400));
        Ok(SPACE)
    }

    fn gone(_: &Path) -> io::Result<Space> {
        Err(io::Error::from(io::ErrorKind::NotConnected))
    }

    #[test]
    fn measures_a_drive_that_answers() {
        let patience = Duration::from_secs(2);
        assert_eq!(measure_with(Path::new("/test/quick"), patience, quick), Measured::Space(SPACE));
        assert_eq!(measure_with(Path::new("/test/gone"), patience, gone), Measured::Failed);
    }

    #[test]
    fn gives_up_on_a_drive_that_doesnt_answer_and_asks_it_once() {
        let mount = Path::new("/test/stuck");
        assert_eq!(measure_with(mount, Duration::from_millis(50), stuck), Measured::Slow);
        // Still on the first ask: not asked again, but waited on, so this gets its answer.
        assert_eq!(measure_with(mount, Duration::from_secs(2), gone), Measured::Space(SPACE));
        assert_eq!(measure_with(mount, Duration::from_secs(2), quick), Measured::Space(SPACE));
    }

    #[test]
    fn a_later_ask_gives_up_by_its_own_patience() {
        let mount = Path::new("/test/stuck-again");
        assert_eq!(measure_with(mount, Duration::from_millis(50), stuck), Measured::Slow);
        assert_eq!(measure_with(mount, Duration::from_millis(50), quick), Measured::Slow);
    }

    #[test]
    fn lists_only_drives_to_mount() {
        let json = r#"{"blockdevices": [
          {"path": "/dev/sda", "type": "disk", "fstype": null, "parttype": null, "label": null, "partlabel": null, "uuid": null, "size": 960197124096, "mountpoints": [null]},
          {"path": "/dev/sda1", "type": "part", "fstype": "exfat", "parttype": "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7", "label": "SSD-960GB", "partlabel": "SSD 960GB", "uuid": "1A2B-3C4D", "size": 960196058624, "mountpoints": [null]},
          {"path": "/dev/sdb1", "type": "part", "fstype": "crypto_LUKS", "parttype": null, "label": "Backup", "partlabel": null, "uuid": "u2", "size": 1, "mountpoints": [null]},
          {"path": "/dev/nvme1n1p2", "type": "part", "fstype": "crypto_LUKS", "parttype": null, "label": null, "partlabel": null, "uuid": "u8", "size": 1, "pkname": "nvme1n1", "mountpoints": [null]},
          {"path": "/dev/mapper/root", "type": "crypt", "fstype": "btrfs", "parttype": null, "label": null, "partlabel": null, "uuid": "u9", "size": 1, "pkname": "nvme1n1p2", "mountpoints": ["/", "/home"]},
          {"path": "/dev/nvme2n1p3", "type": "part", "fstype": "BitLocker", "parttype": "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7", "label": null, "partlabel": "Basic data partition", "uuid": null, "size": 2000000000000, "pkname": "nvme2n1", "mountpoints": [null]},
          {"path": "/dev/sde1", "type": "part", "fstype": "crypto_LUKS", "parttype": null, "label": "Open", "partlabel": null, "uuid": "u10", "size": 1, "pkname": "sde", "mountpoints": [null]},
          {"path": "/dev/mapper/luks-u10", "type": "crypt", "fstype": "ext4", "parttype": null, "label": "Inside", "partlabel": null, "uuid": "u11", "size": 1, "pkname": "sde1", "mountpoints": [null]},
          {"path": "/dev/sdc2", "type": "part", "fstype": "ntfs", "parttype": null, "label": "HD", "partlabel": null, "uuid": "u3", "size": 1, "mountpoints": ["/run/media/u/HD"]},
          {"path": "/dev/nvme0n1p1", "type": "part", "fstype": "vfat", "parttype": "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "label": null, "partlabel": null, "uuid": "u4", "size": 1, "mountpoints": [null]},
          {"path": "/dev/nvme0n1p4", "type": "part", "fstype": "ntfs", "parttype": "de94bba4-06d1-4d40-a16a-bfd50179d6ac", "label": null, "partlabel": null, "uuid": "u5", "size": 1, "mountpoints": [null]},
          {"path": "/dev/zram0", "type": "disk", "fstype": "swap", "parttype": null, "label": null, "partlabel": null, "uuid": "u6", "size": 1, "mountpoints": ["[SWAP]"]},
          {"path": "/dev/loop0", "type": "loop", "fstype": "iso9660", "parttype": null, "label": "CD", "partlabel": null, "uuid": "u7", "size": 1, "mountpoints": [null]},
          {"path": "/dev/sdd1", "type": "part", "fstype": "ext4", "parttype": null, "label": null, "partlabel": "Linux filesystem", "uuid": null, "size": 500107862016, "mountpoints": []}
        ]}"#;
        let drives = parse_lsblk(json);
        let found: Vec<(&str, &str, &str)> =
            drives.iter().map(|d| (d.device.to_str().unwrap(), d.label.as_str(), d.key.to_str().unwrap())).collect();
        assert_eq!(
            found,
            [
                ("/dev/sda1", "SSD-960GB", "1A2B-3C4D"),
                ("/dev/sdb1", "Backup", "u2"),
                ("/dev/nvme2n1p3", "2.0 TB Drive", "/dev/nvme2n1p3"),
                ("/dev/mapper/luks-u10", "Inside", "u11"),
                ("/dev/sdd1", "500 GB Drive", "/dev/sdd1"),
            ]
        );
        let locked: Vec<bool> = drives.iter().map(|d| d.locked).collect();
        assert_eq!(locked, [false, true, true, false, false]);
        assert!(parse_lsblk("not json").is_empty());
    }

    #[test]
    fn reads_where_a_drive_was_unlocked() {
        assert_eq!(unlocked_as("Unlocked /dev/sdb1 as /dev/dm-3.\n"), Some("/dev/dm-3".into()));
        assert_eq!(unlocked_as("nothing useful\n"), None);
    }

    #[test]
    fn tells_a_wrong_passphrase_from_other_failures() {
        let wrong = "Error unlocking /dev/sdb1: GDBus.Error:org.freedesktop.UDisks2.Error.Failed: Error unlocking /dev/sdb1: Failed to activate device: Operation not permitted";
        assert_eq!(unlock_failure(wrong), UnlockError::WrongPassphrase);
        let refused = "Error unlocking /dev/sdb1: GDBus.Error:org.freedesktop.UDisks2.Error.NotAuthorizedCanObtain: Not authorized to perform operation";
        assert_eq!(unlock_failure(refused), UnlockError::Failed("Not authorized to perform operation".into()));
    }

    #[test]
    fn finds_the_encrypted_device_behind_an_unlocked_one() {
        let blocks = std::env::temp_dir().join(format!("toca-blocks-{}", std::process::id()));
        let crypt = blocks.join("dm-3");
        fs::create_dir_all(crypt.join("dm")).unwrap();
        fs::create_dir_all(crypt.join("slaves/sdb1")).unwrap();
        fs::write(crypt.join("dm/uuid"), "CRYPT-LUKS2-abc-luks-abc\n").unwrap();
        let other = blocks.join("dm-4");
        fs::create_dir_all(other.join("dm")).unwrap();
        fs::create_dir_all(other.join("slaves/sdc1")).unwrap();
        fs::write(other.join("dm/uuid"), "LVM-xyz\n").unwrap();
        assert_eq!(encrypted_backing(&blocks, Path::new("/dev/dm-3")), Some("/dev/sdb1".into()));
        assert_eq!(encrypted_backing(&blocks, Path::new("/dev/dm-4")), None);
        assert_eq!(encrypted_backing(&blocks, Path::new("/dev/sda1")), None);
        fs::remove_dir_all(&blocks).ok();
    }

    #[test]
    fn failures_read_as_their_reason() {
        let busy = "Error unmounting /dev/sdc2: GDBus.Error:org.freedesktop.UDisks2.Error.DeviceBusy: \
                    Error unmounting /dev/sdc2: target is busy\n";
        assert_eq!(failure(busy), "Target is busy");
        let refused = "Error mounting /dev/sda1: GDBus.Error:org.freedesktop.UDisks2.Error.NotAuthorizedDismissed: \
                       Not authorized to perform operation\n\n";
        assert_eq!(failure(refused), "Not authorized to perform operation");
        assert_eq!(failure(""), "It failed");
    }

    #[test]
    fn unmounts_a_device_through_udisks_and_the_rest_with_umount() {
        let argv = |command: Command| {
            std::iter::once(command.get_program().to_owned())
                .chain(command.get_args().map(|a| a.to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            argv(unmount_args(Path::new("/run/media/u/HD"), Some(("/dev/sdc2", "ntfs3")))),
            ["udisksctl", "unmount", "--block-device", "/dev/sdc2"]
        );
        assert_eq!(
            argv(unmount_args(Path::new("/mnt/share"), Some(("//nas/share", "cifs")))),
            ["umount", "/mnt/share"]
        );
        assert_eq!(
            argv(unmount_args(Path::new("/run/user/1000/toca/cloud/Google Drive"), Some(("gdrive:", "fuse.rclone")))),
            ["fusermount3", "-u", "/run/user/1000/toca/cloud/Google Drive"]
        );
        assert_eq!(argv(mount_command(Path::new("/dev/sda1"))), ["udisksctl", "mount", "--block-device", "/dev/sda1"]);
    }

    #[test]
    fn one_entry_per_device_root_first() {
        let info = "40 1 0:32 /home /home rw - btrfs /dev/mapper/root rw\n\
                    36 1 0:32 /@ / rw shared:1 - btrfs /dev/mapper/root rw\n\
                    41 36 0:32 /work /work rw - btrfs /dev/mapper/root rw\n\
                    91 36 259:1 / /boot rw - vfat /dev/nvme1n1p1 rw\n\
                    90 36 8:34 / /run/media/u/My\\040HD rw shared:5 - ntfs3 /dev/sdc2 rw\n\
                    92 36 8:36 / /mnt/backup rw - ext4 /dev/sdd1 rw\n\
                    93 36 0:50 / /run/media/u rw - tmpfs tmpfs rw\n\
                    94 36 0:70 / /run/user/1000/toca/cloud/Google\\040Drive rw - fuse.rclone gdrive: rw\n";
        let got: Vec<_> = parse(info, "u").into_iter().map(|m| (m.mount, m.fs_type)).collect();
        assert_eq!(
            got,
            [
                (PathBuf::from("/"), "btrfs".to_string()),
                (PathBuf::from("/mnt/backup"), "ext4".to_string()),
                (PathBuf::from("/run/media/u/My HD"), "ntfs3".to_string()),
                (PathBuf::from("/run/user/1000/toca/cloud/Google Drive"), "fuse.rclone".to_string()),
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
