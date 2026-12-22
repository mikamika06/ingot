mod common;
#[allow(dead_code)]
mod iso_gen;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use ingot_core::unattend::{self, WindowsSetupOptions};
use ingot_core::{Destination, FlashOptions, wim, windows};
use iso_gen::{Item, UdfOpts, build_udf};

fn imagex() -> Option<PathBuf> {
    ["/opt/homebrew/bin/wimlib-imagex", "/usr/local/bin/wimlib-imagex", "/usr/bin/wimlib-imagex"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let mut v = Vec::with_capacity(len + 8);
    while v.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(len);
    v
}

fn make_install_wim(root: &Path, tool: &Path) -> Vec<u8> {
    let src = root.join("wim-src");
    std::fs::create_dir_all(src.join("Windows/System32")).unwrap();
    for i in 0..30 {
        std::fs::write(src.join(format!("Windows/System32/file{i:02}.dll")), noise(i + 1, 120_000 + i as usize * 1013)).unwrap();
    }
    let wim = root.join("install.wim");
    let out = Command::new(tool)
        .args(["capture", src.to_str().unwrap(), wim.to_str().unwrap(), "Test Edition", "--compress=none"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::read(wim).unwrap()
}

fn fat_files(img: &Path, part_offset: u64) -> Vec<(String, Vec<u8>)> {
    let file = std::fs::File::open(img).unwrap();
    let slice = PartSlice { f: file, base: part_offset, pos: 0 };
    let fs = fatfs::FileSystem::new(slice, fatfs::FsOptions::new().update_accessed_date(false)).unwrap();
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), fs.root_dir())];
    while let Some((prefix, dir)) = stack.pop() {
        for e in dir.iter() {
            let e = e.unwrap();
            let name = e.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if e.is_dir() {
                stack.push((path, e.to_dir()));
            } else {
                let mut data = Vec::new();
                e.to_file().read_to_end(&mut data).unwrap();
                out.push((path, data));
            }
        }
    }
    out.sort();
    out
}

struct PartSlice {
    f: std::fs::File,
    base: u64,
    pos: u64,
}

impl std::io::Read for PartSlice {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;
        let n = self.f.read_at(buf, self.base + self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl std::io::Write for PartSlice {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("read only"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl std::io::Seek for PartSlice {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.pos = match to {
            std::io::SeekFrom::Start(p) => p,
            std::io::SeekFrom::Current(d) => (self.pos as i64 + d) as u64,
            std::io::SeekFrom::End(_) => return Err(std::io::Error::other("no end")),
        };
        Ok(self.pos)
    }
}

#[test]
fn windows_iso_becomes_a_fat32_drive_with_split_wim_and_answer_file() {
    let Some(tool) = imagex() else {
        eprintln!("wimlib-imagex not installed; skipping");
        return;
    };
    if wim::available().is_err() {
        eprintln!("libwim not available; skipping");
        return;
    }
    let root = common::out_dir(&format!("windows-{}", std::process::id()));
    let install = make_install_wim(&root, &tool);
    let boot = noise(99, 3 << 20);
    let efi = noise(7, 70_000);
    let items = vec![
        Item::dir("boot"),
        Item::dir("efi"),
        Item::dir("efi/boot"),
        Item::dir("efi/microsoft/boot/fonts"),
        Item::dir("sources"),
        Item::file("bootmgr", noise(3, 400_000)),
        Item::file("bootmgr.efi", noise(4, 1_300_000)),
        Item::file("efi/boot/bootx64.efi", efi.clone()),
        Item::file("setup.exe", noise(5, 90_000)),
        Item::file("sources/boot.wim", boot.clone()),
        Item::file("sources/install.wim", install.clone()),
        Item::file("sources/lang.ini", b"[Available UI Languages]\r\nen-us = 3\r\n\r\n[Fallback Languages]\r\nen-us = en-us\r\n".to_vec()),
        Item::file("sources/ei.cfg", Vec::new()),
    ];
    let iso = root.join("win-test.iso");
    build_udf(&iso, &items, &UdfOpts { label: "CCCOMA_X64FRE_EN-US_DV9".into(), ..UdfOpts::default() });

    let win = windows::inspect(&iso).unwrap().expect("detected as Windows");
    assert_eq!(win.image_language().to_ascii_lowercase(), "en-us");
    assert_eq!(win.label, "CCCOMA_X64F");

    let setup = WindowsSetupOptions {
        bypass_hardware_checks: true,
        allow_local_account: true,
        local_account: Some("Tester".into()),
        skip_privacy_questions: true,
        disable_device_encryption: true,
        ..Default::default()
    };
    let expected_xml = unattend::autounattend_xml(&setup, win.arch, win.image_language()).unwrap().unwrap();

    unsafe { std::env::set_var("INGOT_TEST_SPLIT_MIB", "1") };
    unsafe { std::env::set_var("INGOT_TMPDIR", root.as_os_str()) };
    let out = root.join("stick.img");
    let opts = FlashOptions { file_size: Some(256 << 20), ..FlashOptions::default() };
    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let report = windows::flash_windows(&win, &setup, &Destination::file(&out).unwrap(), &opts, &cancel, &mut |p| {
        if phases.last() != Some(&p.phase) {
            phases.push(p.phase);
        }
    })
    .unwrap();
    unsafe { std::env::remove_var("INGOT_TEST_SPLIT_MIB") };
    assert!(report.verify_secs.is_some());
    assert_eq!(std::fs::metadata(&out).unwrap().len(), 256 << 20);
    assert!(phases.contains(&ingot_core::Phase::PreparingFiles), "{phases:?}");

    let files = fat_files(&out, 1 << 20);
    let get = |p: &str| files.iter().find(|(n, _)| n.eq_ignore_ascii_case(p)).map(|(_, d)| d.clone());
    assert_eq!(get("sources/boot.wim").unwrap(), boot);
    assert_eq!(get("efi/boot/bootx64.efi").unwrap(), efi);
    assert!(get("sources/install.wim").is_none(), "install.wim must be replaced by parts");
    assert_eq!(String::from_utf8(get("autounattend.xml").unwrap()).unwrap(), expected_xml);
    let parts: Vec<&(String, Vec<u8>)> = files.iter().filter(|(n, _)| n.to_ascii_lowercase().ends_with(".swm")).collect();
    assert!(parts.len() >= 3, "{:?}", files.iter().map(|f| &f.0).collect::<Vec<_>>());

    let check = root.join("check");
    std::fs::create_dir_all(&check).unwrap();
    for (name, data) in &parts {
        std::fs::write(check.join(Path::new(name).file_name().unwrap()), data).unwrap();
    }
    wim::verify_split(&check.join("install.swm"), &mut |_, _| {}, &cancel).unwrap();
    let applied = root.join("applied");
    let st = Command::new(&tool)
        .args(["apply", check.join("install.swm").to_str().unwrap(), "1", applied.to_str().unwrap()])
        .arg(format!("--ref={}", check.join("install*.swm").display()))
        .output()
        .unwrap();
    assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
    let mut a = Vec::new();
    std::fs::File::open(applied.join("Windows/System32/file07.dll")).unwrap().read_to_end(&mut a).unwrap();
    assert_eq!(a, noise(8, 120_000 + 7 * 1013));

    let leftovers: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("ingot-windows-"))
        .collect();
    assert!(leftovers.is_empty(), "temporary folder left behind");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn plain_disk_images_are_not_windows_installers() {
    let root = common::out_dir(&format!("windows-plain-{}", std::process::id()));
    let raw = root.join("plain.img");
    std::fs::write(&raw, noise(5, 3 << 20)).unwrap();
    assert!(windows::inspect(&raw).unwrap().is_none());
    let mut mbr = vec![0u8; 1 << 20];
    mbr[446 + 4] = 0x83;
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    let hybrid = root.join("mbr.img");
    std::fs::write(&hybrid, &mbr).unwrap();
    assert!(windows::inspect(&hybrid).unwrap().is_none());
    std::fs::remove_dir_all(&root).unwrap();
}
