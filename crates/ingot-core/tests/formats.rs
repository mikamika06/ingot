#![cfg_attr(not(target_os = "macos"), allow(unused_imports))]

mod common;

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use common::*;
use ingot_core::{Destination, Error, FlashOptions, Format, Policy, guard, image};

fn small_raw(name: &str, size: u64, seed: u64) -> PathBuf {
    let p = images_dir().join(name);
    make_image(&p, size, seed);
    p
}

#[cfg(target_os = "macos")]
fn fill_ram_disk(disk: &RamDisk, byte: u8) {
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    assert_eq!(approved.drive().kind, ingot_core::DriveKind::RamDisk);
    let f = OpenOptions::new().write(true).open(&disk.raw).unwrap();
    let block = vec![byte; 1 << 20];
    let mut off = 0u64;
    while off < disk.bytes {
        let n = (disk.bytes - off).min(block.len() as u64) as usize;
        f.write_all_at(&block[..n], off).unwrap();
        off += n as u64;
    }
}

fn expected_size_known(kind: Kind) -> bool {
    matches!(kind, Kind::Raw | Kind::XzMt | Kind::XzSingle | Kind::ZipDeflate | Kind::ZipStored)
}

#[test]
fn every_format_to_file_is_byte_exact() {
    let len = 3 * 1024 * 1024 + 1234;
    let raw = small_raw("small-3m.img", len, 7);
    let expect = std::fs::read(&raw).unwrap();
    for kind in ALL_KINDS {
        let src = compressed(&raw, kind);
        let info = image::inspect(&src).unwrap();
        if expected_size_known(kind) {
            assert_eq!(info.image_size, Some(len), "{kind:?}");
        } else {
            assert_eq!(info.image_size, None, "{kind:?}");
        }
        let out = out_dir("formats-file").join(format!("{kind:?}.img"));
        let report = flash_to_file(&src, &out);
        assert_eq!(report.image_bytes, len, "{kind:?}");
        assert!(report.verify_secs.is_some());
        assert_eq!(std::fs::read(&out).unwrap(), expect, "{kind:?} output differs");
        std::fs::remove_file(&out).unwrap();
    }
}

#[test]
#[cfg(target_os = "macos")]
fn every_format_to_ram_disk_is_byte_exact() {
    let len = 3 * 1024 * 1024 + 1234;
    let raw = small_raw("small-3m.img", len, 7);
    let expect = std::fs::read(&raw).unwrap();
    let disk = RamDisk::new(8 << 20);
    let padded = len.div_ceil(512) * 512;
    for kind in ALL_KINDS {
        fill_ram_disk(&disk, 0xAA);
        let src = compressed(&raw, kind);
        let report = flash_to_ram(&src, &disk);
        assert_eq!(report.image_bytes, len, "{kind:?}");
        assert!(!report.ejected);
        let back = disk.read_prefix(padded + 4096);
        assert_eq!(&back[..len as usize], &expect[..], "{kind:?} device content differs");
        assert!(back[len as usize..padded as usize].iter().all(|&b| b == 0), "{kind:?} padding not zero");
        assert!(back[padded as usize..].iter().all(|&b| b == 0xAA), "{kind:?} wrote past the image");
    }
}

#[test]
fn edge_sizes_on_file_and_ram_disk() {
    #[cfg(target_os = "macos")]
    let disk = RamDisk::new(16 << 20);
    for (i, size) in [1u64, 511, 512, 4 << 20, (8 << 20) + 1, (12 << 20) - 512].into_iter().enumerate() {
        let raw = small_raw(&format!("edge-{size}.img"), size, 100 + i as u64);
        let expect = std::fs::read(&raw).unwrap();
        let out = out_dir("edge").join(format!("{size}.img"));
        flash_to_file(&raw, &out);
        assert_eq!(std::fs::read(&out).unwrap(), expect, "file size {size}");
        std::fs::remove_file(&out).unwrap();
        #[cfg(target_os = "macos")]
        {
            let gz = compressed(&raw, Kind::Gz);
            fill_ram_disk(&disk, 0x55);
            flash_to_ram(&gz, &disk);
            let back = disk.read_prefix(size);
            assert_eq!(&back[..size as usize], &expect[..], "ram size {size}");
            std::fs::remove_file(&gz).unwrap();
        }
    }
}

#[test]
fn concatenated_xz_streams() {
    let a = small_raw("cat-a.img", 1 << 20, 11);
    let b = small_raw("cat-b.img", (1 << 20) + 77, 12);
    let xa = compressed(&a, Kind::XzSingle);
    let xb = compressed(&b, Kind::XzMt);
    let joined = images_dir().join("cat-ab.img.xz");
    let mut data = std::fs::read(&xa).unwrap();
    data.extend_from_slice(&[0u8; 8]);
    data.extend_from_slice(&std::fs::read(&xb).unwrap());
    std::fs::write(&joined, &data).unwrap();
    let (streams, size) = ingot_core::testing::xz_uncompressed_size(&joined).unwrap();
    assert_eq!(streams, 2);
    assert_eq!(size, (2 << 20) + 77);
    let mut expect = std::fs::read(&a).unwrap();
    expect.extend_from_slice(&std::fs::read(&b).unwrap());
    let out = out_dir("xzcat").join("out.img");
    flash_to_file(&joined, &out);
    assert_eq!(std::fs::read(&out).unwrap(), expect);
    std::fs::remove_file(&out).unwrap();
}

fn flash_err(src: &Path, out: &Path) -> Error {
    let info = match image::inspect(src) {
        Ok(i) => i,
        Err(e) => return e,
    };
    let dest = Destination::file(out).unwrap();
    let cancel = AtomicBool::new(false);
    ingot_core::flash(&info, &dest, &FlashOptions::default(), &cancel, &mut |_| {}).unwrap_err()
}

#[test]
fn damaged_archives_fail_cleanly() {
    let raw = small_raw("damage.img", 2 << 20, 21);
    let dir = out_dir("damage");
    let out = dir.join("out.img");
    for kind in [Kind::Gz, Kind::XzSingle, Kind::XzMt, Kind::Zst, Kind::Bz2, Kind::ZipDeflate, Kind::ZipStored] {
        let src = compressed(&raw, kind);
        let data = std::fs::read(&src).unwrap();
        let truncated = dir.join(format!("trunc-{kind:?}"));
        std::fs::write(&truncated, &data[..data.len() * 2 / 3]).unwrap();
        let e = flash_err(&truncated, &out);
        assert!(!matches!(e, Error::Refused(_)), "{kind:?}: {e}");
        let mut flipped = data.clone();
        let at = data.len() / 2;
        flipped[at] ^= 0x5A;
        let bad = dir.join(format!("flip-{kind:?}"));
        std::fs::write(&bad, &flipped).unwrap();
        let e = flash_err(&bad, &out);
        assert!(!matches!(e, Error::Refused(_)), "{kind:?}: {e}");
    }
}

#[test]
#[cfg(target_os = "macos")]
fn too_large_is_refused_before_or_during_writing() {
    let raw = small_raw("toolarge.img", 3 << 20, 31);
    let disk = RamDisk::new(2 << 20);
    fill_ram_disk(&disk, 0xAA);
    let info = image::inspect(&raw).unwrap();
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    let cancel = AtomicBool::new(false);
    let e = ingot_core::flash(&info, &Destination::device(approved), &FlashOptions::default(), &cancel, &mut |_| {})
        .unwrap_err();
    assert!(matches!(e, Error::TooLarge { .. }), "{e}");
    assert!(disk.read_prefix(2 << 20).iter().all(|&b| b == 0xAA), "nothing may be written when the size is known");

    let gz = compressed(&raw, Kind::Gz);
    let info = image::inspect(&gz).unwrap();
    assert_eq!(info.image_size, None);
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    let e = ingot_core::flash(&info, &Destination::device(approved), &FlashOptions::default(), &cancel, &mut |_| {})
        .unwrap_err();
    assert!(matches!(e, Error::TooLarge { .. }), "{e}");
}

#[test]
fn dmg_and_empty_files_are_rejected() {
    let dir = out_dir("reject");
    let dmg = dir.join("fake.dmg");
    let mut data = vec![0u8; 4096];
    data[4096 - 512..4096 - 508].copy_from_slice(b"koly");
    std::fs::write(&dmg, &data).unwrap();
    assert!(matches!(image::inspect(&dmg), Err(Error::Image(_))));
    let empty = dir.join("empty.img");
    std::fs::write(&empty, b"").unwrap();
    assert!(image::inspect(&empty).is_err());
    assert!(image::inspect(&dir).is_err());
}

#[test]
fn zip_picks_the_image_entry() {
    let dir = out_dir("zippick");
    let img = small_raw("zippick.img", (1 << 20) + 3, 41);
    let readme = dir.join("README.txt");
    std::fs::write(&readme, vec![b'x'; 3 << 20]).unwrap();
    let z = dir.join("bundle.zip");
    let _ = std::fs::remove_file(&z);
    let st = std::process::Command::new("zip")
        .args(["-q", "-j", z.to_str().unwrap(), readme.to_str().unwrap(), img.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(st.success());
    let info = image::inspect(&z).unwrap();
    assert_eq!(info.format, Format::Zip);
    assert_eq!(info.inner_name.as_deref(), Some("zippick.img"));
    let out = dir.join("out.img");
    flash_to_file(&z, &out);
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(&img).unwrap());

    let z2 = dir.join("noimage.zip");
    let other = dir.join("notes.md");
    std::fs::write(&other, b"hello").unwrap();
    let _ = std::fs::remove_file(&z2);
    let st = std::process::Command::new("zip")
        .args(["-q", "-j", z2.to_str().unwrap(), readme.to_str().unwrap(), other.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(st.success());
    assert!(image::inspect(&z2).is_err());
}

#[test]
fn cancel_stops_the_flash() {
    let raw = small_raw("cancel.img", 32 << 20, 51);
    let out = out_dir("cancel").join("out.img");
    let info = image::inspect(&raw).unwrap();
    let dest = Destination::file(&out).unwrap();
    let cancel = AtomicBool::new(false);
    let opts = FlashOptions { chunk_size: 1 << 20, ..Default::default() };
    let e = ingot_core::flash(&info, &dest, &opts, &cancel, &mut |p| {
        if p.bytes > 0 {
            cancel.store(true, Ordering::SeqCst);
        }
    })
    .unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
}

#[test]
#[cfg(target_os = "macos")]
fn progress_reports_phases_in_order() {
    let raw = small_raw("progress.img", 6 << 20, 61);
    let disk = RamDisk::new(8 << 20);
    let info = image::inspect(&raw).unwrap();
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let mut last_fraction = 0.0;
    let opts = FlashOptions { chunk_size: 1 << 20, eject: false, ..Default::default() };
    ingot_core::flash(&info, &Destination::device(approved), &opts, &cancel, &mut |p| {
        if phases.last() != Some(&p.phase) {
            phases.push(p.phase);
            last_fraction = 0.0;
        }
        assert!(p.fraction + 1e-9 >= last_fraction);
        last_fraction = p.fraction;
    })
    .unwrap();
    use ingot_core::Phase::*;
    assert_eq!(phases, vec![Preparing, Authorizing, Writing, Syncing, Verifying, Done]);
    let _ = std::io::stdout().flush();
}

#[test]
fn output_file_may_not_be_the_image_itself() {
    let raw = small_raw("selfwrite.img", 1 << 20, 99);
    let before = std::fs::read(&raw).unwrap();
    let e = flash_err(&raw, &raw);
    assert!(matches!(e, Error::Refused(_)), "{e}");
    assert_eq!(std::fs::read(&raw).unwrap(), before, "the image must be untouched");
}

#[test]
fn bad_block_passes_run_before_the_image_is_written() {
    use ingot_core::job::{Boot, Job, default_layout, run};
    let src = small_raw("bb-src.img", 2 * 1024 * 1024 + 512, 41);
    let out = images_dir().join("bb-out.img");
    let _ = std::fs::remove_file(&out);
    let info = image::inspect(&src).unwrap();
    let boot = Boot::Image { info, live: None };
    let layout = default_layout(&boot, Some(8 << 20));
    let job = Job { boot, layout, persistence: None, setup: Default::default(), bad_blocks_passes: 2 };
    let opts = FlashOptions { file_size: Some(8 << 20), eject: false, ..Default::default() };
    let mut checked = 0f64;
    let mut on = |p: &ingot_core::Progress| {
        if p.phase == ingot_core::Phase::CheckingBlocks {
            checked = checked.max(p.fraction);
        }
    };
    let report = run(&job, &Destination::File(out.clone()), &opts, &AtomicBool::new(false), &mut on).unwrap();
    assert!(checked > 0.99, "bad block progress reached {checked}");
    assert_eq!(report.image_bytes, std::fs::metadata(&src).unwrap().len());
    let written = std::fs::read(&out).unwrap();
    let original = std::fs::read(&src).unwrap();
    assert_eq!(&written[..original.len()], &original[..]);
    let _ = std::fs::remove_file(&out);
}
