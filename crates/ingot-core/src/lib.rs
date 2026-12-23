pub mod access;
mod buf;
#[cfg(target_os = "linux")]
mod dbus;
pub mod download;
mod error;
pub mod exfat;
pub mod ext4;
pub mod fat32;
pub mod flash;
pub mod format;
pub mod guard;
pub mod image;
pub mod iso;
pub mod job;
pub mod live;
#[macro_use]
pub mod log;
pub mod parttable;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub mod linux;
#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod unsupported;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use unsupported as sys;
pub mod regional;
pub mod unattend;
pub mod wim;
pub mod windows;
mod xzindex;

pub use error::Error;
pub use flash::{AuthMode, Destination, FlashOptions, Phase, Progress, Report, flash};
pub use guard::{Approved, Drive, DriveKind, Policy, Refusal, Verdict};
pub use image::{Format, ImageInfo};

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

pub fn human_rate(bytes_per_sec: f64) -> String {
    format!("{}/s", human_bytes(bytes_per_sec.max(0.0) as u64))
}

#[doc(hidden)]
pub mod testing {
    use std::path::Path;

    pub fn demo_drive(id: &str, name: &str, bus: &str, size: u64) -> crate::Drive {
        crate::Drive {
            id: id.to_string(),
            node: format!("/dev/{id}"),
            raw_node: format!("/dev/r{id}"),
            name: name.to_string(),
            bus: bus.to_string(),
            size,
            block_size: 512,
            kind: crate::DriveKind::Removable,
            large: false,
            volumes: Vec::new(),
            fingerprint: crate::guard::Fingerprint {
                size,
                block_size: 512,
                media_name: Some(name.to_string()),
                bus: Some(bus.to_string()),
                tree_path: None,
                registry_name: None,
                kind: crate::DriveKind::Removable,
            },
        }
    }

    pub fn xz_uncompressed_size(path: &Path) -> Option<(u32, u64)> {
        let f = std::fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        crate::xzindex::summarize(&f, len).map(|s| (s.streams, s.uncompressed))
    }
}
