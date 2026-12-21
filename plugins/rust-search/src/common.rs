// Shared by rs and rs-launcher: drive discovery and the pipe client.
#![allow(dead_code)]
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW, QueryDosDeviceW};

const DRIVE_FIXED: u32 = 3;

#[allow(unused_imports)] // each binary uses its own part
pub use winrust_common::search::{ask, drive_letters, pipe_name};

/// The file system's name (`NTFS`, `FAT32`, `exFAT`, `ReFS`) and the volume's serial number. None: nothing readable is
/// mounted there (an empty card reader, a locked BitLocker volume).
pub fn volume(d: char) -> Option<(String, u32)> {
    let root: Vec<u16> = format!("{d}:\\").encode_utf16().chain([0]).collect();
    let (mut fs, mut serial) = ([0u16; 16], 0u32);
    let null = std::ptr::null_mut();
    let ok = unsafe { GetVolumeInformationW(root.as_ptr(), null, 0, &mut serial, null as _, null as _, fs.as_mut_ptr(), 16) };
    (ok != 0).then(|| (String::from_utf16_lossy(&fs).trim_end_matches('\0').to_string(), serial))
}

/// A drive indexed by walking its folders instead of reading the MFT and the USN journal: any readable volume that is
/// not NTFS. A drive without a readable volume goes the NTFS way, whose error says what is wrong.
pub fn walked(d: char) -> bool {
    volume(d).is_some_and(|(fs, _)| fs != "NTFS")
}

/// A volume on a real disk (`\Device\HarddiskVolume7`). Cloud and virtual drives also call themselves fixed (Google Drive
/// is a "fixed FAT32 disk", so are rclone and other Dokan/WinFsp mounts): walking those would fetch every folder listing
/// over the network.
fn disk_device(dev: &str) -> bool {
    dev.strip_prefix(r"\Device\HarddiskVolume").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn device(d: char) -> String {
    let (name, mut buf) = ([d as u16, b':' as u16, 0], [0u16; 260]);
    let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    String::from_utf16_lossy(buf[..n.min(buf.len())].split(|&c| c == 0).next().unwrap_or(&[]))
}

/// Fixed (non-removable, non-network) drives the service indexes by itself: NTFS ones through the MFT and the journal,
/// the rest (FAT32, exFAT, ReFS) by a walk, and those only on a real disk.
pub fn fixed_drives() -> Vec<char> {
    drive_letters()
        .into_iter()
        .filter(|&d| {
            let root: Vec<u16> = format!("{d}:\\").encode_utf16().chain([0]).collect();
            let fixed = unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_FIXED;
            fixed && volume(d).is_some_and(|(fs, _)| fs == "NTFS" || disk_device(&device(d)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_volumes_of_a_real_disk_are_walked() {
        assert!(disk_device(r"\Device\HarddiskVolume7") && disk_device(r"\Device\HarddiskVolume12"));
        assert!(!disk_device(r"\Device\HarddiskVolume"), "no number");
        assert!(!disk_device(r"\Device\Volume{d3a1b2c4-0000-0000-0000-100000000000}"), "Dokan: Google Drive, rclone");
        assert!(!disk_device(r"\Device\WinFsp.Disk\Volume{d3a1b2c4}"));
        assert!(!disk_device(r"\Device\LanmanRedirector\;Z:0000\server\share"));
        assert!(!disk_device(""), "QueryDosDevice failed");
    }
}
