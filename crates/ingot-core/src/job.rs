use std::sync::atomic::AtomicBool;

use crate::error::Error;
use crate::flash::{self, Destination, FlashOptions, Progress, Report};
use crate::image::{self, ImageInfo};
use crate::live::{self, LiveIso};
use crate::unattend::WindowsSetupOptions;
use crate::windows::{self, WindowsIso};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionScheme {
    Mbr,
    Gpt,
}

impl PartitionScheme {
    pub fn label(self) -> &'static str {
        match self {
            PartitionScheme::Mbr => "MBR",
            PartitionScheme::Gpt => "GPT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetSystem {
    Uefi,
    BiosOrUefi,
    Bios,
}

impl TargetSystem {
    pub fn label(self) -> &'static str {
        match self {
            TargetSystem::Uefi => "UEFI (non CSM)",
            TargetSystem::BiosOrUefi => "BIOS or UEFI",
            TargetSystem::Bios => "BIOS (or UEFI-CSM)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSystem {
    Fat32,
    ExFat,
}

impl FileSystem {
    pub fn label(self) -> &'static str {
        match self {
            FileSystem::Fat32 => "FAT32",
            FileSystem::ExFat => "exFAT",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Boot {
    NonBootable,
    Image { info: ImageInfo, live: Option<LiveIso> },
    Windows(WindowsIso),
}

impl Boot {
    pub fn inspect(path: &std::path::Path) -> Result<Boot, Error> {
        let info = image::inspect(path)?;
        if info.format == image::Format::Raw {
            if let Some(w) = windows::inspect(&info.path)? {
                return Ok(Boot::Windows(w));
            }
            let live = live::inspect(&info.path)?;
            return Ok(Boot::Image { info, live });
        }
        Ok(Boot::Image { info, live: None })
    }

    pub fn display_name(&self) -> String {
        match self {
            Boot::NonBootable => "Non bootable".into(),
            Boot::Image { info, .. } => info.display_name(),
            Boot::Windows(w) => w.display_name(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choices {
    pub schemes: Vec<PartitionScheme>,
    pub targets: Vec<(PartitionScheme, Vec<TargetSystem>)>,
    pub file_systems: Vec<FileSystem>,
    pub clusters: Vec<(FileSystem, Vec<u32>, u32)>,
    pub default_label: String,
    pub label_max: usize,
    pub locked_by_image: bool,
    pub persistence_max: Option<u64>,
    pub image_option: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub scheme: PartitionScheme,
    pub target: TargetSystem,
    pub fs: FileSystem,
    pub cluster: Option<u32>,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub boot: Boot,
    pub layout: Layout,
    pub persistence: Option<u64>,
    pub setup: WindowsSetupOptions,
    pub bad_blocks_passes: u8,
}

fn fat32_clusters(drive_size: Option<u64>, gpt: bool) -> (Vec<u32>, u32) {
    match drive_size {
        Some(size) => {
            let (list, def) = crate::fat32::cluster_choices(size, 512, gpt);
            (list, def.unwrap_or(0))
        }
        None => (Vec::new(), 0),
    }
}

fn exfat_clusters(drive_size: Option<u64>, gpt: bool) -> (Vec<u32>, u32) {
    match drive_size {
        Some(size) => crate::format::exfat_clusters(size, 512, gpt),
        None => (Vec::new(), 0),
    }
}

pub fn choices(boot: &Boot, drive_size: Option<u64>) -> Choices {
    match boot {
        Boot::Windows(w) => {
            let bios = w.arch != crate::iso::WinArch::Arm64;
            let (fat_list, fat_def) = fat32_clusters(drive_size, true);
            Choices {
                schemes: vec![PartitionScheme::Gpt, PartitionScheme::Mbr],
                targets: vec![
                    (PartitionScheme::Gpt, vec![TargetSystem::Uefi]),
                    (PartitionScheme::Mbr, if bios { vec![TargetSystem::BiosOrUefi, TargetSystem::Uefi] } else { vec![TargetSystem::Uefi] }),
                ],
                file_systems: vec![FileSystem::Fat32],
                clusters: vec![(FileSystem::Fat32, fat_list, fat_def)],
                default_label: w.label.clone(),
                label_max: 11,
                locked_by_image: false,
                persistence_max: None,
                image_option: Some("Standard Windows installation".into()),
            }
        }
        Boot::Image { info, live } => {
            let (scheme, target) = image_scheme(info);
            Choices {
                schemes: vec![scheme],
                targets: vec![(scheme, vec![target])],
                file_systems: vec![],
                clusters: vec![],
                default_label: live.as_ref().map(|l| l.name.clone()).unwrap_or_default(),
                label_max: 0,
                locked_by_image: true,
                persistence_max: live.as_ref().map(|l| drive_size.map(|d| l.max_persistence(d)).unwrap_or(0)),
                image_option: live.as_ref().map(|l| l.name.clone()),
            }
        }
        Boot::NonBootable => {
            let (fat_list, fat_def) = fat32_clusters(drive_size, false);
            let (ex_list, ex_def) = exfat_clusters(drive_size, false);
            let large = drive_size.is_some_and(|s| s > 32 << 30);
            Choices {
                schemes: vec![PartitionScheme::Mbr, PartitionScheme::Gpt],
                targets: vec![
                    (PartitionScheme::Mbr, vec![TargetSystem::BiosOrUefi]),
                    (PartitionScheme::Gpt, vec![TargetSystem::Uefi]),
                ],
                file_systems: if large { vec![FileSystem::ExFat, FileSystem::Fat32] } else { vec![FileSystem::Fat32, FileSystem::ExFat] },
                clusters: vec![(FileSystem::Fat32, fat_list, fat_def), (FileSystem::ExFat, ex_list, ex_def)],
                default_label: "USB DRIVE".into(),
                label_max: 11,
                locked_by_image: false,
                persistence_max: None,
                image_option: None,
            }
        }
    }
}

pub fn image_scheme(info: &ImageInfo) -> (PartitionScheme, TargetSystem) {
    use std::os::unix::fs::FileExt;
    let mut head = vec![0u8; 34 * 512];
    let ok = info.format == image::Format::Raw
        && std::fs::File::open(&info.path).ok().and_then(|f| f.read_exact_at(&mut head, 0).ok()).is_some();
    if !ok || head[510] != 0x55 || head[511] != 0xaa {
        return (PartitionScheme::Mbr, TargetSystem::BiosOrUefi);
    }
    let bios = head[..440].iter().any(|b| *b != 0) && head[..5] != [0xcd, 0x18, 0xf4, 0xeb, 0xfd];
    let esp_guid = crate::parttable::guid_bytes("C12A7328-F81F-11D2-BA4B-00A0C93EC93B");
    if &head[512..520] == b"EFI PART" {
        let uefi = (0..128).any(|i| head[1024 + i * 128..1024 + i * 128 + 16] == esp_guid);
        let target = match (bios, uefi) {
            (true, true) => TargetSystem::BiosOrUefi,
            (true, false) => TargetSystem::Bios,
            _ => TargetSystem::Uefi,
        };
        return (PartitionScheme::Gpt, target);
    }
    let uefi = (0..4).any(|i| head[446 + i * 16 + 4] == 0xef);
    let target = match (bios, uefi) {
        (true, true) => TargetSystem::BiosOrUefi,
        (false, true) => TargetSystem::Uefi,
        _ => TargetSystem::Bios,
    };
    (PartitionScheme::Mbr, target)
}

pub fn clusters_for(boot: &Boot, layout: &Layout, drive_size: Option<u64>) -> (Vec<u32>, u32) {
    let gpt = layout.scheme == PartitionScheme::Gpt;
    match (boot, layout.fs) {
        (Boot::Image { .. }, _) => (Vec::new(), 0),
        (_, FileSystem::Fat32) => fat32_clusters(drive_size, gpt),
        (_, FileSystem::ExFat) => exfat_clusters(drive_size, gpt),
    }
}

pub fn default_layout(boot: &Boot, drive_size: Option<u64>) -> Layout {
    let c = choices(boot, drive_size);
    let scheme = c.schemes.first().copied().unwrap_or(PartitionScheme::Mbr);
    let target = c
        .targets
        .iter()
        .find(|(s, _)| *s == scheme)
        .and_then(|(_, t)| t.first().copied())
        .unwrap_or(TargetSystem::BiosOrUefi);
    let fs = c.file_systems.first().copied().unwrap_or(FileSystem::Fat32);
    Layout { scheme, target, fs, cluster: None, label: c.default_label }
}

pub fn run(
    job: &Job,
    dest: &Destination,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, Error> {
    crate::log!(
        "Start: {} | {} | {} | {} | label \"{}\" | cluster {}",
        job.boot.display_name(),
        job.layout.scheme.label(),
        job.layout.target.label(),
        job.layout.fs.label(),
        job.layout.label,
        job.layout.cluster.map(|c| c.to_string()).unwrap_or_else(|| "default".into())
    );
    let passes = job.bad_blocks_passes.min(4);
    for pass in 0..passes {
        let byte = [0x55u8, 0xaa, 0xff, 0x00][pass as usize];
        crate::log!("Bad block check, pass {} of {passes}: writing 0x{byte:02X} over the whole drive and reading it back", pass + 1);
        let mut wrap = |p: &Progress| {
            let mut q = p.clone();
            if matches!(q.phase, crate::Phase::Writing | crate::Phase::Verifying) {
                let half = if q.phase == crate::Phase::Verifying { 0.5 } else { 0.0 };
                q.fraction = (pass as f64 + half + q.fraction * 0.5) / passes as f64;
                q.phase = crate::Phase::CheckingBlocks;
            }
            on_progress(&q);
        };
        match flash::check_pattern(dest, byte, opts, cancel, &mut wrap) {
            Ok(()) => crate::log!("Bad block check, pass {}: no bad blocks", pass + 1),
            Err(Error::VerifyMismatch { offset, .. }) => {
                return Err(Error::System(format!(
                    "Bad blocks found: the drive did not keep the 0x{byte:02X} test pattern near byte {offset}. It is faulty or holds less than it claims; do not use it."
                )));
            }
            Err(e) => return Err(e),
        }
    }
    match &job.boot {
        Boot::Windows(w) => {
            let layout = windows::WinLayout {
                fat: crate::fat32::FatOptions {
                    gpt: job.layout.scheme == PartitionScheme::Gpt,
                    bios_boot: job.layout.scheme == PartitionScheme::Mbr && job.layout.target == TargetSystem::BiosOrUefi,
                    cluster: job.layout.cluster,
                },
                label: Some(job.layout.label.clone()),
            };
            windows::flash_windows_with(w, &job.setup, &layout, dest, opts, cancel, on_progress)
        }
        Boot::Image { info, live: Some(l) } if job.persistence.is_some_and(|p| p > 0) => {
            crate::live::flash_live(info, l, job.persistence.unwrap_or(0), dest, opts, cancel, on_progress)
        }
        Boot::Image { info, .. } => flash::flash(info, dest, opts, cancel, on_progress),
        Boot::NonBootable => crate::format::format(&job.layout, dest, opts, cancel, on_progress),
    }
}
