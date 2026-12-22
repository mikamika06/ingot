use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::Error;
use crate::flash;
use crate::fat32::{self, FatFile, FatInput, FatLayout, FatOptions};
use crate::iso::{self, IsoFile, IsoMode, IsoTree, WinArch};
use crate::unattend::{self, WindowsSetupOptions};
use crate::wim;

pub const FAT32_MAX_FILE: u64 = (4 << 30) - 1;

#[derive(Clone, Debug)]
pub struct WindowsIso {
    pub path: PathBuf,
    pub file_size: u64,
    pub arch: WinArch,
    pub install_image: String,
    pub install_size: u64,
    pub ui_language: Option<String>,
    pub label: String,
    pub data_size: u64,
    tree: IsoTree,
}

pub fn inspect(path: &Path) -> Result<Option<WindowsIso>, Error> {
    let (mode, tree) = match iso::detect_mode(path) {
        Ok(found) => found,
        Err(Error::Image(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let IsoMode::Windows { arch, install_image, install_size, ui_language } = mode else { return Ok(None) };
    let Some(tree) = tree else { return Err(Error::Image("the Windows image could not be read".into())) };
    let file_size = std::fs::metadata(path).map_err(|e| Error::io("Cannot read the image", e))?.len();
    let data_size = tree.files.iter().map(|f| f.size).sum();
    let label = fat_label(&tree.label);
    Ok(Some(WindowsIso {
        path: path.to_path_buf(),
        file_size,
        arch,
        install_image,
        install_size,
        ui_language,
        label,
        data_size,
        tree,
    }))
}

fn fat_label(iso_label: &str) -> String {
    let mut out: String = iso_label
        .chars()
        .filter_map(|c| {
            let c = c.to_ascii_uppercase();
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' { Some(c) } else { None }
        })
        .take(11)
        .collect();
    if out.is_empty() {
        out = "WINDOWS".into();
    }
    out
}

impl WindowsIso {
    pub fn display_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.path.display().to_string())
    }

    pub fn arch_label(&self) -> &'static str {
        match self.arch {
            WinArch::X64 => "x64",
            WinArch::Arm64 => "ARM64",
            WinArch::X86 => "x86",
        }
    }

    pub fn needs_split(&self) -> bool {
        self.install_size > FAT32_MAX_FILE
    }

    pub fn temp_space_needed(&self) -> u64 {
        if self.needs_split() { self.install_size * 2 + (256 << 20) } else { 0 }
    }

    pub fn min_drive_size(&self) -> u64 {
        let data = self.data_size + (self.tree.files.len() as u64) * (32 << 10);
        data + data / 64 + (64 << 20)
    }

    pub fn image_language(&self) -> &str {
        self.ui_language.as_deref().unwrap_or("en-US")
    }
}

enum Source {
    Iso(IsoFile),
    Temp(PathBuf),
    Bytes(Arc<Vec<u8>>),
}

pub(crate) struct Prepared {
    pub layout: FatLayout,
    pub input: FatInput,
    sources: Vec<Source>,
    iso: Arc<File>,
    _temp: Option<TempDir>,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(need: u64) -> Result<TempDir, Error> {
    let base = std::env::var_os("INGOT_TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let free = free_space(&base).unwrap_or(0);
    if free < need {
        return Err(Error::System(format!(
            "Splitting install.wim needs {} of free space in {}, but only {} is free.",
            crate::human_bytes(need),
            base.display(),
            crate::human_bytes(free)
        )));
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = base.join(format!("ingot-windows-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| Error::io("Cannot create a temporary folder", e))?;
    Ok(TempDir(dir))
}

fn free_space(path: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

pub(crate) fn temp_base() -> PathBuf {
    std::env::var_os("INGOT_TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WinLayout {
    pub fat: FatOptions,
    pub label: Option<String>,
}

pub(crate) fn prepare(
    win: &WindowsIso,
    setup: &WindowsSetupOptions,
    layout: &WinLayout,
    disk_size: u64,
    block_size: u32,
    progress: &mut dyn FnMut(&str, u64, u64),
    cancel: &AtomicBool,
) -> Result<Prepared, Error> {
    let iso = Arc::new(File::open(&win.path).map_err(|e| Error::io("Cannot open the image", e))?);
    let xml = unattend::autounattend_xml(setup, win.arch, win.image_language())?;

    let mut files: Vec<FatFile> = Vec::new();
    let mut sources: Vec<Source> = Vec::new();
    let install_key = win.install_image.to_ascii_lowercase();
    for f in &win.tree.files {
        let lower = f.path.to_ascii_lowercase();
        if (win.needs_split() || split_policy().0) && lower == install_key {
            continue;
        }
        if lower == "autounattend.xml" && xml.is_some() {
            continue;
        }
        if f.size > FAT32_MAX_FILE {
            return Err(Error::Image(format!("{} is larger than FAT32 allows and cannot be split", f.path)));
        }
        files.push(FatFile { path: f.path.clone(), size: f.size });
        sources.push(Source::Iso(f.clone()));
    }
    if let Some(xml) = xml {
        let bytes = xml.into_bytes();
        files.push(FatFile { path: "autounattend.xml".into(), size: bytes.len() as u64 });
        sources.push(Source::Bytes(Arc::new(bytes)));
    }

    let mut temp = None;
    let (forced, part_size) = split_policy();
    if win.needs_split() || forced {
        let dir = temp_dir(win.install_size * 2 + (256 << 20))?;
        let Some(install) = win.tree.find(&win.install_image).cloned() else {
            return Err(Error::Image(format!("{} is missing", win.install_image)));
        };
        let extracted = dir.0.join("install.wim");
        copy_out(&iso, &install, &extracted, &mut |done, total| progress("Copying install.wim", done, total), cancel)?;
        let parts_dir = dir.0.join("parts");
        std::fs::create_dir_all(&parts_dir).map_err(|e| Error::io("Cannot create a temporary folder", e))?;
        let first = parts_dir.join("install.swm");
        let parts = wim::split(&extracted, &first, part_size, &mut |d, t| progress("Splitting install.wim", d, t), cancel)?;
        let _ = std::fs::remove_file(&extracted);
        wim::verify_split(&first, &mut |d, t| progress("Checking the split parts", d, t), cancel)?;
        let dir_of_install = win.install_image.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        for p in &parts {
            let size = std::fs::metadata(p).map_err(|e| Error::io("Cannot read a split part", e))?.len();
            if size > FAT32_MAX_FILE {
                return Err(Error::Image("a split part of install.wim is still larger than FAT32 allows".into()));
            }
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let path = if dir_of_install.is_empty() { name } else { format!("{dir_of_install}/{name}") };
            files.push(FatFile { path, size });
            sources.push(Source::Temp(p.clone()));
        }
        temp = Some(dir);
    }

    let label = layout.label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| win.label.clone());
    let input = FatInput { label, files, dirs: win.tree.dirs.clone(), time: None };
    let planned = fat32::plan_with(&input, disk_size, block_size, layout.fat)?;
    crate::log!(
        "FAT32 layout: {} partition at {} MiB, {} bytes per cluster, {} clusters, label \"{}\"{}",
        if planned.gpt { "GPT" } else { "MBR" },
        planned.partition_offset >> 20,
        planned.cluster_size,
        planned.clusters,
        planned.label,
        if planned.bios_boot { ", BIOS boot code installed" } else { "" }
    );
    Ok(Prepared { layout: planned, input, sources, iso, _temp: temp })
}

fn split_policy() -> (bool, u64) {
    match std::env::var("INGOT_TEST_SPLIT_MIB").ok().and_then(|v| v.parse::<u64>().ok()) {
        Some(m) if m > 0 => (true, m << 20),
        _ => (false, wim::FAT32_PART_SIZE),
    }
}

fn copy_out(
    iso: &Arc<File>,
    file: &IsoFile,
    to: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let mut r = iso::open_reader(iso.clone(), file.clone());
    let mut out = File::create(to).map_err(|e| Error::io("Cannot write a temporary file", e))?;
    let mut buf = vec![0u8; 8 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let n = r.read(&mut buf).map_err(|e| Error::SourceRead { source: e })?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| Error::io("Cannot write a temporary file", e))?;
        done += n as u64;
        progress(done, file.size);
    }
    if done != file.size {
        return Err(Error::Image(format!("install.wim ended after {done} of {} bytes", file.size)));
    }
    Ok(())
}

impl Prepared {
    pub(crate) fn into_reader(self) -> (Box<dyn Read + Send>, FatLayout, Option<TempHold>) {
        let Prepared { layout, input, sources, iso, _temp } = self;
        let sources = Arc::new(sources);
        let open: fat32::OpenFile = Box::new(move |i: usize| -> io::Result<Box<dyn Read + Send>> {
            match sources.get(i) {
                Some(Source::Iso(f)) => Ok(iso::open_reader(iso.clone(), f.clone())),
                Some(Source::Temp(p)) => Ok(Box::new(File::open(p)?)),
                Some(Source::Bytes(b)) => Ok(Box::new(io::Cursor::new(SharedBytes(b.clone())))),
                None => Err(io::Error::new(io::ErrorKind::NotFound, "no such file in the plan")),
            }
        });
        let reader = fat32::stream(&layout, &input, open);
        (reader, layout, _temp.map(TempHold))
    }
}

pub(crate) struct TempHold(#[allow(dead_code)] TempDir);

struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

pub fn flash_windows(
    win: &WindowsIso,
    setup: &WindowsSetupOptions,
    dest: &flash::Destination,
    opts: &flash::FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&flash::Progress),
) -> Result<flash::Report, Error> {
    flash_windows_with(win, setup, &WinLayout::default(), dest, opts, cancel, on_progress)
}

#[allow(clippy::too_many_arguments)]
pub fn flash_windows_with(
    win: &WindowsIso,
    setup: &WindowsSetupOptions,
    layout: &WinLayout,
    dest: &flash::Destination,
    opts: &flash::FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&flash::Progress),
) -> Result<flash::Report, Error> {
    crate::log!("Windows image {} ({}, {} bytes of files, {} is {} bytes)", win.display_name(), win.arch_label(), win.data_size, win.install_image, win.install_size);
    let mut tracker = flash::Tracker::new(on_progress);
    tracker.phase(flash::Phase::Preparing);
    let (disk_size, block) = match dest {
        flash::Destination::Device(a) => (a.drive().size, a.drive().block_size as u32),
        flash::Destination::File(_) => match opts.file_size {
            Some(s) => (s, 512),
            None => return Err(Error::System("writing a Windows drive to a file needs a disk size".into())),
        },
    };
    if let flash::Destination::Device(a) = dest {
        let d = a.drive();
        if [win.path.as_path(), temp_base().as_path()].iter().any(|p| flash::source_on_target(d, p)) {
            return Err(Error::SourceOnTarget);
        }
    }
    tracker.phase(flash::Phase::PreparingFiles);
    let weights = [("Copying install.wim", 0.0, 0.3), ("Splitting install.wim", 0.3, 0.75), ("Checking the split parts", 0.75, 1.0)];
    let mut on_prep = |step: &str, done: u64, total: u64| {
        let (lo, hi) = weights.iter().find(|w| w.0 == step).map(|w| (w.1, w.2)).unwrap_or((0.0, 1.0));
        let f = if total > 0 { done as f64 / total as f64 } else { 0.0 };
        tracker.tick(done, Some(total), lo + (hi - lo) * f, false);
    };
    let prepared = prepare(win, setup, layout, disk_size, block, &mut on_prep, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let write_len = prepared.layout.write_len;
    let sources: [&Path; 2] = [&win.path, &temp_base()];
    let opened = flash::open_target(dest, &sources, &win.display_name(), Some(write_len), Some(disk_size), opts, cancel, &mut tracker)?;
    let (reader, layout, hold) = prepared.into_reader();
    let counter = crate::image::Counter::default();
    let payload = flash::Payload { reader, consumed: &counter, source_total: write_len, image_total: Some(write_len), tail: layout.tail_wipe, extra: layout.extra.clone() };
    let report = flash::write_and_finish(opened, dest, payload, opts, cancel, &mut tracker);
    drop(hold);
    report
}
