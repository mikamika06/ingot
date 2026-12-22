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

pub fn choices(boot: &Boot, drive_size: Option<u64>) -> Choices {
    match boot {
        Boot::Windows(w) => Choices {
            schemes: vec![PartitionScheme::Mbr],
            targets: vec![(PartitionScheme::Mbr, vec![TargetSystem::Uefi])],
            file_systems: vec![FileSystem::Fat32],
            clusters: vec![(FileSystem::Fat32, vec![], 0)],
            default_label: w.label.clone(),
            label_max: 11,
            locked_by_image: false,
            persistence_max: None,
            image_option: Some("Standard Windows installation".into()),
        },
        Boot::Image { .. } => Choices {
            schemes: vec![PartitionScheme::Mbr],
            targets: vec![(PartitionScheme::Mbr, vec![TargetSystem::BiosOrUefi])],
            file_systems: vec![],
            clusters: vec![],
            default_label: String::new(),
            label_max: 0,
            locked_by_image: true,
            persistence_max: None,
            image_option: None,
        },
        Boot::NonBootable => {
            let _ = drive_size;
            Choices {
                schemes: vec![PartitionScheme::Mbr],
                targets: vec![(PartitionScheme::Mbr, vec![TargetSystem::BiosOrUefi])],
                file_systems: vec![FileSystem::Fat32],
                clusters: vec![(FileSystem::Fat32, vec![], 0)],
                default_label: "USB".into(),
                label_max: 11,
                locked_by_image: false,
                persistence_max: None,
                image_option: None,
            }
        }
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
    match &job.boot {
        Boot::Windows(w) => windows::flash_windows(w, &job.setup, dest, opts, cancel, on_progress),
        Boot::Image { info, .. } => flash::flash(info, dest, opts, cancel, on_progress),
        Boot::NonBootable => Err(Error::System("Formatting a drive as non-bootable is not built yet.".into())),
    }
}
