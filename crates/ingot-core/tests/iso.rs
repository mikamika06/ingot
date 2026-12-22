mod common;
mod iso_gen;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use ingot_core::Error;
use ingot_core::iso::{self, FsKind, IsoMode, IsoTree, WinArch};
use iso_gen::*;
use sha2::{Digest, Sha256};

fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn base_items() -> Vec<Item> {
    vec![
        Item::file("alpha.txt", pattern(1, 1)),
        Item::file("empty.bin", Vec::new()),
        Item::file("s2047.bin", pattern(2047, 2)),
        Item::file("s2048.bin", pattern(2048, 3)),
        Item::file("s2049.bin", pattern(2049, 4)),
        Item::file("big/three-mb.bin", pattern(3 * 1024 * 1024 + 123, 5)),
        Item::file("nested/a/b/c/d/deep.txt", pattern(100, 6)),
        Item::file("nested/a/sibling.dat", pattern(5000, 7)),
        Item::dir("emptydir"),
        Item::dir("nested/empty-inner/also-empty"),
        Item::file("Mixed Case Dir/File With Spaces.TXT", pattern(777, 8)),
        Item::file("Привіт ü.txt", pattern(300, 9)),
        Item::file(&format!("{}.txt", "long-name-".repeat(6)), pattern(64, 10)),
        Item::file("zeros/zero-blocks.bin", vec![0u8; 5 * 2048]),
    ]
}

fn udf_items() -> Vec<Item> {
    let mut v = base_items();
    v.push(Item::file(&format!("{}.bin", "x".repeat(96)), pattern(10, 11)));
    v
}

fn small_items() -> Vec<Item> {
    vec![
        Item::file("a.txt", pattern(10, 21)),
        Item::file("dir/b.bin", pattern(9000, 22)),
        Item::file("dir/sub/c.bin", pattern(4100, 23)),
        Item::file("dir/sub/zero.bin", vec![0u8; 4096]),
        Item::dir("dir/sub/inner"),
        Item::dir("empty"),
        Item::file("Привіт.txt", pattern(20, 24)),
    ]
}

fn iso_safe_items() -> Vec<Item> {
    vec![
        Item::file("README.TXT", pattern(1234, 31)),
        Item::file("DIR1/DATA.BIN", pattern(40000, 32)),
        Item::file("DIR1/SUB2/X.Y", pattern(3, 33)),
        Item::dir("EMPTYDIR"),
    ]
}

fn pe(machine: u16) -> Vec<u8> {
    let mut b = vec![0u8; 512];
    b[0] = b'M';
    b[1] = b'Z';
    b[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    b[0x80..0x84].copy_from_slice(b"PE\0\0");
    b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
    b
}

fn utf16le_bom(s: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFE];
    for u in s.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

fn windows_items() -> Vec<Item> {
    vec![
        Item::file("bootmgr", pattern(4000, 41)),
        Item::file("bootmgr.efi", pe(0x8664)),
        Item::file("efi/boot/bootx64.efi", pe(0x8664)),
        Item::file("efi/microsoft/boot/bcd", pattern(3000, 42)),
        Item::file("sources/install.wim", pattern(70000, 43)),
        Item::file("sources/boot.wim", pattern(20000, 44)),
        Item::file(
            "sources/lang.ini",
            utf16le_bom("[Available UI Languages]\r\nuk-UA = 3\r\n\r\n[Fallback Languages]\r\nuk-UA = en-us\r\n"),
        ),
        Item::file("sources/uk-ua/setup.exe.mui", pattern(500, 45)),
        Item::dir("support"),
    ]
}

fn out(sub: &str) -> PathBuf {
    common::out_dir(&format!("iso/{sub}"))
}

fn nfc(s: &str) -> String {
    s.replace("u\u{308}", "\u{fc}")
}

fn sort_paths(v: &mut [String]) {
    v.sort_by(|a, b| a.split('/').cmp(b.split('/')));
}

fn expected(items: &[Item]) -> (Vec<String>, BTreeMap<String, Vec<u8>>) {
    let mut dirs = BTreeSet::new();
    let mut files = BTreeMap::new();
    for it in items {
        let parts: Vec<&str> = it.path.split('/').collect();
        let parents = if it.data.is_some() { parts.len() - 1 } else { parts.len() };
        for i in 1..=parents {
            dirs.insert(parts[..i].join("/"));
        }
        if let Some(d) = &it.data {
            files.insert(it.path.clone(), d.to_vec());
        }
    }
    let mut dirs: Vec<String> = dirs.into_iter().collect();
    sort_paths(&mut dirs);
    (dirs, files)
}

fn read_all(r: &mut dyn Read, chunk: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; chunk];
    loop {
        let n = r.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn check_tree(image: &Path, items: &[Item], kind: FsKind) -> IsoTree {
    let f = File::open(image).unwrap();
    let image_len = f.metadata().unwrap().len();
    let tree = iso::read_tree(&f).unwrap_or_else(|e| panic!("{}: {e}", image.display()));
    assert_eq!(tree.kind, kind, "{}", image.display());
    let (dirs, files) = expected(items);
    let got_dirs: Vec<String> = tree.dirs.iter().map(|d| nfc(d)).collect();
    assert_eq!(got_dirs, dirs, "{}: directories", image.display());
    let mut sorted = tree.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
    sort_paths(&mut sorted);
    assert_eq!(sorted, tree.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), "files are sorted");
    let got: BTreeSet<String> = tree.files.iter().map(|f| nfc(&f.path)).collect();
    let want: BTreeSet<String> = files.keys().cloned().collect();
    assert_eq!(got, want, "{}: file list", image.display());
    let shared = Arc::new(File::open(image).unwrap());
    for file in &tree.files {
        let want = &files[&nfc(&file.path)];
        assert_eq!(file.size, want.len() as u64, "{}: size of {}", image.display(), file.path);
        assert_eq!(file.extents.iter().map(|e| e.len).sum::<u64>(), file.size, "extent sum of {}", file.path);
        for e in &file.extents {
            assert!(e.len > 0);
            if e.recorded {
                assert!(e.offset + e.len <= image_len, "{}: extent past end", file.path);
            } else {
                assert_eq!(e.offset, 0);
            }
        }
        let got = read_all(&mut file.reader(&f), 8192);
        assert!(got == *want, "{}: content of {} differs", image.display(), file.path);
        let mut owned = iso::open_reader(shared.clone(), file.clone());
        let got = read_all(&mut owned, 3 << 20);
        assert!(got == *want, "{}: owned reader content of {} differs", image.display(), file.path);
        if file.size < 10000 {
            let got = read_all(&mut file.reader(&f), 7);
            assert!(got == *want, "{}: 7-byte reads of {} differ", image.display(), file.path);
        }
        assert!(tree.find(&file.path.to_uppercase()).is_some() || !file.path.is_ascii(), "find {}", file.path);
        assert_eq!(tree.find(&file.path), Some(file));
    }
    tree
}

fn materialize(dir: &Path, items: &[Item]) {
    if dir.exists() {
        std::fs::remove_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(dir).unwrap();
    for it in items {
        let p = dir.join(&it.path);
        match &it.data {
            None => std::fs::create_dir_all(&p).unwrap(),
            Some(d) => {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, d.to_vec()).unwrap();
            }
        }
    }
}

fn run(program: &str, args: &[&str]) -> bool {
    match Command::new(program).args(args).output() {
        Ok(o) if o.status.success() => true,
        Ok(o) => panic!("{program} {args:?} failed: {}", String::from_utf8_lossy(&o.stderr)),
        Err(e) => {
            println!("note: skipping {program}: {e}");
            false
        }
    }
}

fn have(program: &str) -> bool {
    let ok =
        Command::new("sh").args(["-c", &format!("command -v {program}")]).output().is_ok_and(|o| o.status.success());
    if !ok {
        println!("note: {program} is not installed, its fixtures are skipped");
    }
    ok
}

fn image_err(r: Result<IsoTree, Error>) -> String {
    match r {
        Err(Error::Image(m)) => m,
        Err(e) => panic!("expected an image error, got {e:?}"),
        Ok(t) => panic!("expected an error, got a tree with {} files", t.files.len()),
    }
}

fn variants() -> Vec<(&'static str, UdfOpts)> {
    let d = UdfOpts::default();
    vec![
        ("v102-fe-short", UdfOpts { rev: 0x0102, ..d.clone() }),
        ("v150-fe-long-aed", UdfOpts { rev: 0x0150, ad: Ad::Long, extent_blocks: 7, gap: 1, ..d.clone() }),
        (
            "v201-efe-ext-embedded-cs16",
            UdfOpts {
                rev: 0x0201,
                efe: true,
                ad: Ad::Ext,
                extent_blocks: 3,
                gap: 1,
                max_ads_in_entry: 4,
                ads_per_aed: 5,
                zero_unrecorded: true,
                embed_max: 1500,
                force16: true,
                label: "Тест мітка".into(),
                ..d.clone()
            },
        ),
        (
            "v250-efe-long-metadata",
            UdfOpts { rev: 0x0250, efe: true, ad: Ad::Long, metadata: true, extent_blocks: 64, gap: 2, ..d.clone() },
        ),
        (
            "v260-efe-short-in-metadata-aed-lastanchor-4096",
            UdfOpts {
                rev: 0x0260,
                efe: true,
                ad: Ad::Short,
                metadata: true,
                zero_unrecorded: true,
                extent_blocks: 2,
                max_ads_in_entry: 3,
                ads_per_aed: 3,
                anchor_256: false,
                strategy4096: true,
                ..d.clone()
            },
        ),
        (
            "v250-fe-long-metadata-embedded-cs16",
            UdfOpts {
                rev: 0x0250,
                efe: false,
                ad: Ad::Long,
                metadata: true,
                embed_max: 600,
                force16: true,
                ..d.clone()
            },
        ),
        ("v102-lastanchor-4096", UdfOpts { anchor_256: false, strategy4096: true, ..d.clone() }),
    ]
}

#[test]
fn synthetic_udf_variants_read_back_exactly() {
    let dir = out("synthetic");
    let mut items = udf_items();
    items.push(Item::file(&format!("{}.dat", "Ж".repeat(120)), pattern(33, 12)));
    for (name, opts) in variants() {
        let path = dir.join(format!("{name}.iso"));
        build_udf(&path, &items, &opts);
        let tree = check_tree(&path, &items, FsKind::Udf);
        assert_eq!(tree.label, opts.label, "{name}");
        let zeros = tree.find("zeros/zero-blocks.bin").unwrap();
        assert_eq!(zeros.extents.iter().any(|e| !e.recorded), opts.zero_unrecorded, "{name}: {:?}", zeros.extents);
        if opts.gap > 0 {
            let big = tree.find("big/three-mb.bin").unwrap();
            let per = opts.extent_blocks * 2048;
            assert_eq!(big.extents.len() as u64, big.size.div_ceil(per), "{name}");
        }
        if opts.embed_max > 0 {
            let small = tree.find("alpha.txt").unwrap();
            assert_eq!(small.extents.len(), 1);
            assert!(!small.extents[0].offset.is_multiple_of(2048), "{name}: embedded data sits inside its entry");
        }
        let (mode, t) = iso::detect_mode(&path).unwrap();
        assert_eq!(mode, IsoMode::DataOnly, "{name}");
        assert_eq!(t.as_ref(), Some(&tree));
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn udf_falls_back_to_reserve_descriptors_and_metadata_mirror() {
    let dir = out("fallback");
    let items = small_items();
    let opts = UdfOpts { rev: 0x0250, efe: true, ad: Ad::Long, metadata: true, ..UdfOpts::default() };
    let path = dir.join("meta.iso");
    build_udf(&path, &items, &opts);
    let f = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    f.write_all_at(&[0x5A; 8], 272 * 2048 + 40).unwrap();
    f.write_all_at(&[0xA5; 8], 34 * 2048 + 100).unwrap();
    drop(f);
    check_tree(&path, &items, FsKind::Udf);
    let f = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    f.write_all_at(&[0x5A; 8], 50 * 2048 + 100).unwrap();
    drop(f);
    let msg = image_err(iso::read_tree(&File::open(&path).unwrap()));
    assert!(msg.contains("neither volume descriptor sequence"), "{msg}");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn hostile_udf_images_are_refused() {
    let dir = out("hostile");
    let items = small_items();
    let cases = [
        (Hostile::DirCycle, "loops back"),
        (Hostile::AedLoop, "loop"),
        (Hostile::HugeDir, "more than allowed"),
        (Hostile::DotDotName, "unusable name"),
        (Hostile::SlashName, "unusable name"),
        (Hostile::DuplicateName, "more than once"),
        (Hostile::DataPastPartition, "outside its partition"),
        (Hostile::TypeMismatch, "disagrees"),
    ];
    for (hostile, needle) in cases {
        for metadata in [false, true] {
            let opts = UdfOpts {
                rev: if metadata { 0x0250 } else { 0x0102 },
                efe: metadata,
                ad: Ad::Long,
                metadata,
                extent_blocks: 1,
                hostile,
                ..UdfOpts::default()
            };
            let path = dir.join(format!("{hostile:?}-{metadata}.iso"));
            build_udf(&path, &items, &opts);
            let msg = image_err(iso::read_tree(&File::open(&path).unwrap()));
            assert!(msg.contains(needle), "{hostile:?} metadata={metadata}: {msg}");
            assert!(msg.starts_with("The UDF file system in this ISO image is damaged or unsupported"), "{msg}");
            std::fs::remove_file(&path).unwrap();
        }
    }

    let path = dir.join("truncated.iso");
    build_udf(&path, &items, &UdfOpts::default());
    let len = std::fs::metadata(&path).unwrap().len();
    let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.set_len(len - 6 * 2048).unwrap();
    drop(f);
    let msg = image_err(iso::read_tree(&File::open(&path).unwrap()));
    assert!(msg.contains("beyond the end of the image"), "{msg}");

    build_udf(&path, &items, &UdfOpts::default());
    let f = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    f.write_all_at(&[0x77], 272 * 2048 + 300).unwrap();
    drop(f);
    let msg = image_err(iso::read_tree(&File::open(&path).unwrap()));
    assert!(msg.contains("CRC") || msg.contains("checksum"), "{msg}");

    let opts = UdfOpts { rev: 0x0250, efe: true, ad: Ad::Long, metadata: true, ..UdfOpts::default() };
    build_udf(&path, &items, &opts);
    for blk in [34u64, 50] {
        let f = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut b = vec![0u8; 2048];
        f.read_exact_at(&mut b, blk * 2048).unwrap();
        let at = b.windows(23).position(|w| w == b"*UDF Metadata Partition").unwrap();
        b[at..at + 23].copy_from_slice(b"*UDF Virtual Partition\0");
        resign(&mut b);
        f.write_all_at(&b, blk * 2048).unwrap();
    }
    let msg = image_err(iso::read_tree(&File::open(&path).unwrap()));
    assert!(msg.contains("virtual allocation table"), "{msg}");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn iso9660_multi_extent_and_hostile_records() {
    let dir = out("multi");
    let data = Data::Bytes(pattern(300_000, 51));
    let path = dir.join("multi.iso");
    build_iso9660_multi(&path, "SPLIT.BIN", &data, 64 * 1024, IsoHostile::None);
    let f = File::open(&path).unwrap();
    let tree = iso::read_tree(&f).unwrap();
    assert_eq!(tree.kind, FsKind::Iso9660);
    assert_eq!(tree.label, "MULTI_TEST");
    assert_eq!(tree.files.len(), 1);
    let file = &tree.files[0];
    assert_eq!(file.path, "SPLIT.BIN");
    assert_eq!(file.size, 300_000);
    assert_eq!(file.extents.len(), 5);
    assert_eq!(read_all(&mut file.reader(&f), 65536), data.to_vec());
    for (hostile, needle) in [
        (IsoHostile::DirLoop, "loops back"),
        (IsoHostile::UnfinishedMultiExtent, "not finished"),
        (IsoHostile::RecordCrossesSector, "malformed"),
    ] {
        build_iso9660_multi(&path, "SPLIT.BIN", &data, 64 * 1024, hostile);
        let msg = image_err(iso::read_tree(&File::open(&path).unwrap()));
        assert!(msg.contains(needle), "{hostile:?}: {msg}");
        assert!(msg.starts_with("The ISO 9660 file system"), "{msg}");
    }
    std::fs::remove_file(&path).unwrap();
}

fn windows_case(dir: &Path, name: &str, items: &[Item], prefix: Option<&[u8]>) -> (IsoMode, Option<IsoTree>) {
    let path = dir.join(format!("{name}.iso"));
    build_udf(&path, items, &UdfOpts { label: "CCCOMA_X64FRE_UK-UA_DV9".into(), ..UdfOpts::default() });
    if let Some(p) = prefix {
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.write_all_at(p, 0).unwrap();
    }
    let r = iso::detect_mode(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    r
}

fn mbr() -> Vec<u8> {
    let mut b = vec![0u8; 512];
    b[446] = 0x80;
    b[510] = 0x55;
    b[511] = 0xAA;
    b
}

#[test]
fn windows_layouts_are_detected() {
    let dir = out("windows");
    let base = windows_items();
    let (mode, tree) = windows_case(&dir, "x64", &base, None);
    assert_eq!(
        mode,
        IsoMode::Windows {
            arch: WinArch::X64,
            install_image: "sources/install.wim".into(),
            install_size: 70000,
            ui_language: Some("uk-UA".into()),
        }
    );
    assert_eq!(tree.unwrap().label, "CCCOMA_X64FRE_UK-UA_DV9");

    let (mode, _) = windows_case(&dir, "x64-mbr", &base, Some(&mbr()));
    assert!(matches!(mode, IsoMode::Windows { arch: WinArch::X64, .. }), "{mode:?}");

    let upper = vec![
        Item::file("EFI/BOOT/BOOTAA64.EFI", pe(0xAA64)),
        Item::file("SOURCES/INSTALL.ESD", pattern(9000, 61)),
        Item::file("SOURCES/LANG.INI", b"\xEF\xBB\xBF[Available UI Languages]\nde-DE = 3\n".to_vec()),
    ];
    let (mode, _) = windows_case(&dir, "arm64", &upper, None);
    assert_eq!(
        mode,
        IsoMode::Windows {
            arch: WinArch::Arm64,
            install_image: "SOURCES/INSTALL.ESD".into(),
            install_size: 9000,
            ui_language: Some("de-DE".into()),
        }
    );

    let ansi = vec![
        Item::file("efi/boot/bootia32.efi", pe(0x014C)),
        Item::file("sources/install.wim", pattern(100, 62)),
        Item::file(
            "sources/lang.ini",
            b"; comment \xE9\r\n[Fallback Languages]\r\nfr-FR = en-us\r\n[available ui languages]\r\n\r\n; x\r\nfr-FR = 3\r\nen-GB = 1\r\n".to_vec(),
        ),
    ];
    let (mode, _) = windows_case(&dir, "x86", &ansi, None);
    assert_eq!(
        mode,
        IsoMode::Windows {
            arch: WinArch::X86,
            install_image: "sources/install.wim".into(),
            install_size: 100,
            ui_language: Some("fr-FR".into()),
        }
    );

    let folder = vec![
        Item::file("efi/boot/bootx64.efi", pe(0x8664)),
        Item::file("sources/install.wim", pattern(100, 63)),
        Item::dir("sources/dlmanifests"),
        Item::file("sources/pt-br/setup.exe.mui", pattern(10, 64)),
    ];
    let (mode, _) = windows_case(&dir, "folder-lang", &folder, None);
    assert!(matches!(&mode, IsoMode::Windows { ui_language: Some(l), .. } if l == "pt-br"), "{mode:?}");

    let bootmgr_only = |machine: u16| {
        vec![
            Item::file("bootmgr", pattern(100, 65)),
            Item::file("BOOTMGR.EFI", pe(machine)),
            Item::file("sources/install.wim", pattern(100, 66)),
        ]
    };
    let (mode, _) = windows_case(&dir, "bootmgr-arm", &bootmgr_only(0xAA64), None);
    assert!(matches!(mode, IsoMode::Windows { arch: WinArch::Arm64, ui_language: None, .. }), "{mode:?}");
    let (mode, _) = windows_case(&dir, "bootmgr-unknown", &bootmgr_only(0x1234), None);
    assert_eq!(mode, IsoMode::DataOnly);

    let no_loader = vec![Item::file("sources/install.wim", pattern(100, 67)), Item::file("bootmgr", pattern(10, 68))];
    let (mode, _) = windows_case(&dir, "no-loader", &no_loader, None);
    assert_eq!(mode, IsoMode::DataOnly);
    let (mode, _) = windows_case(&dir, "no-loader-mbr", &no_loader, Some(&mbr()));
    assert_eq!(mode, IsoMode::Hybrid);

    let no_image =
        vec![Item::file("efi/boot/bootx64.efi", pe(0x8664)), Item::file("sources/boot.wim", pattern(10, 69))];
    let (mode, _) = windows_case(&dir, "no-image", &no_image, None);
    assert_eq!(mode, IsoMode::DataOnly);
}

#[test]
fn hybrid_and_data_only_detection() {
    let dir = out("hybrid");
    let plain = dir.join("plain.iso");
    build_iso9660_multi(&plain, "FILE.BIN", &Data::Bytes(pattern(5000, 71)), 1 << 20, IsoHostile::None);
    let bytes = std::fs::read(&plain).unwrap();
    let (mode, tree) = iso::detect_mode(&plain).unwrap();
    assert_eq!(mode, IsoMode::DataOnly);
    assert_eq!(tree.unwrap().files.len(), 1);

    let variant = |name: &str, patch: &dyn Fn(&mut Vec<u8>)| {
        let mut b = bytes.clone();
        patch(&mut b);
        let p = dir.join(name);
        std::fs::write(&p, &b).unwrap();
        let r = iso::detect_mode(&p);
        std::fs::remove_file(&p).unwrap();
        r
    };
    let (mode, tree) = variant("mbr.iso", &|b| b[..512].copy_from_slice(&mbr())).unwrap();
    assert_eq!(mode, IsoMode::Hybrid);
    assert!(tree.is_some());
    let (mode, _) = variant("mbr-typed.iso", &|b| {
        b[..512].copy_from_slice(&mbr());
        b[446] = 0;
        b[450] = 0xEF;
    })
    .unwrap();
    assert_eq!(mode, IsoMode::Hybrid);
    let (mode, _) = variant("mbr-empty.iso", &|b| {
        b[510] = 0x55;
        b[511] = 0xAA;
    })
    .unwrap();
    assert_eq!(mode, IsoMode::DataOnly);
    let (mode, _) = variant("gpt512.iso", &|b| b[512..520].copy_from_slice(b"EFI PART")).unwrap();
    assert_eq!(mode, IsoMode::Hybrid);
    let (mode, _) = variant("gpt2048.iso", &|b| b[2048..2056].copy_from_slice(b"EFI PART")).unwrap();
    assert_eq!(mode, IsoMode::Hybrid);
    let (mode, tree) = variant("raw-mbr.img", &|b| {
        b.iter_mut().for_each(|x| *x = 0x11);
        b[..512].copy_from_slice(&mbr());
    })
    .unwrap();
    assert_eq!((mode, tree), (IsoMode::Hybrid, None));
    let r = variant("raw.img", &|b| b.iter_mut().for_each(|x| *x = 0x11));
    assert!(matches!(r, Err(Error::Image(_))), "{r:?}");
    let r = iso::detect_mode(&dir.join("does-not-exist.iso"));
    assert!(matches!(r, Err(Error::Io { .. })), "{r:?}");
    let r = variant("tiny.img", &|b| b.truncate(100));
    assert!(matches!(r, Err(Error::Image(_))), "{r:?}");
    std::fs::remove_file(&plain).unwrap();
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn tagged_blocks(img: &[u8]) -> Vec<usize> {
    (0..img.len() / 2048)
        .filter(|&i| {
            let b = &img[i * 2048..i * 2048 + 16];
            let id = u16::from_le_bytes([b[0], b[1]]);
            let sum = b.iter().enumerate().filter(|&(j, _)| j != 4).fold(0u8, |a, (_, &x)| a.wrapping_add(x));
            sum == b[4] && b.iter().any(|&x| x != 0) && (1..=9).contains(&id) | (256..=266).contains(&id)
        })
        .collect()
}

fn exercise(path: &Path) {
    let f = File::open(path).unwrap();
    if let Ok(tree) = iso::read_tree(&f) {
        for file in &tree.files {
            let mut r = file.reader(&f).take(8 << 20);
            let mut sink = Vec::new();
            let _ = r.read_to_end(&mut sink);
        }
        let _ = tree.find("sources/install.wim");
    }
    let _ = iso::detect_mode(path);
}

#[test]
fn fuzzed_images_never_panic() {
    let dir = out("fuzz");
    let items = small_items();
    let mut bases = Vec::new();
    for (i, opts) in [
        UdfOpts {
            rev: 0x0250,
            efe: true,
            ad: Ad::Long,
            metadata: true,
            extent_blocks: 1,
            max_ads_in_entry: 3,
            ..Default::default()
        },
        UdfOpts {
            rev: 0x0201,
            efe: true,
            ad: Ad::Ext,
            embed_max: 800,
            extent_blocks: 2,
            zero_unrecorded: true,
            ..Default::default()
        },
        UdfOpts {
            rev: 0x0102,
            ad: Ad::Short,
            strategy4096: true,
            max_ads_in_entry: 2,
            extent_blocks: 1,
            ..Default::default()
        },
    ]
    .iter()
    .enumerate()
    {
        let p = dir.join(format!("base{i}.iso"));
        build_udf(&p, &items, opts);
        bases.push(std::fs::read(&p).unwrap());
        std::fs::remove_file(&p).unwrap();
    }
    let p = dir.join("base-iso.iso");
    build_iso9660_multi(&p, "SPLIT.BIN", &Data::Bytes(pattern(20000, 81)), 4096, IsoHostile::None);
    bases.push(std::fs::read(&p).unwrap());
    std::fs::remove_file(&p).unwrap();

    let mut rng = Rng(0xDEC0_DE12_3456_789B);
    let target = dir.join("case.iso");
    let mut ok = 0;
    for round in 0..600 {
        let base = &bases[round % bases.len()];
        let mut img = base.clone();
        match rng.below(4) {
            0 => {
                let cut = rng.below(img.len() as u64) as usize;
                img.truncate(cut);
            }
            1 => {
                for _ in 0..1 + rng.below(16) {
                    let at = rng.below(img.len() as u64) as usize;
                    img[at] = rng.next() as u8;
                }
            }
            _ => {
                let blocks = tagged_blocks(base);
                for _ in 0..1 + rng.below(4) {
                    if blocks.is_empty() {
                        let at = rng.below(img.len() as u64) as usize;
                        img[at] ^= 0x40;
                        continue;
                    }
                    let blk = blocks[rng.below(blocks.len() as u64) as usize];
                    let at = blk * 2048 + 16 + rng.below(512) as usize;
                    match rng.below(3) {
                        0 => img[at] = rng.next() as u8,
                        1 => img[at] ^= 1 << rng.below(8),
                        _ => {
                            let v = [0u8, 0xFF, 0x7F, 0x80, 1][rng.below(5) as usize];
                            img[at] = v;
                        }
                    }
                    let blk_bytes = &mut img[blk * 2048..blk * 2048 + 2048];
                    resign(blk_bytes);
                }
            }
        }
        let mut fh = File::create(&target).unwrap();
        fh.write_all(&img).unwrap();
        drop(fh);
        exercise(&target);
        if iso::read_tree(&File::open(&target).unwrap()).is_ok() {
            ok += 1;
        }
    }
    println!("fuzz: {ok} of 600 mutated images still parsed");
    std::fs::remove_file(&target).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_makehybrid_fixtures() {
    let dir = out("makehybrid");
    let src_udf = dir.join("src-udf");
    let src_base = dir.join("src-base");
    let src_safe = dir.join("src-safe");
    let src_win = dir.join("src-win");
    materialize(&src_udf, &udf_items());
    materialize(&src_base, &base_items());
    materialize(&src_safe, &iso_safe_items());
    materialize(&src_win, &windows_items());
    let make = |name: &str, src: &Path, fs: &[&str]| -> PathBuf {
        let out = dir.join(name);
        let _ = std::fs::remove_file(&out);
        let mut args = vec!["makehybrid", "-o", out.to_str().unwrap()];
        args.extend_from_slice(fs);
        args.extend_from_slice(&["-default-volume-name", "INGOT_TEST", src.to_str().unwrap()]);
        assert!(run("/usr/bin/hdiutil", &args));
        out
    };
    for v in ["1.02", "1.50"] {
        let p = make(&format!("udf{v}.iso"), &src_udf, &["-udf", "-udf-version", v, "-iso", "-joliet"]);
        let tree = check_tree(&p, &udf_items(), FsKind::Udf);
        assert_eq!(tree.label, "INGOT_TEST");
        assert_eq!(iso::detect_mode(&p).unwrap().0, IsoMode::DataOnly);
        println!("makehybrid UDF {v}: {} files, {} dirs", tree.files.len(), tree.dirs.len());
        std::fs::remove_file(&p).unwrap();
    }
    let p = make("joliet.iso", &src_base, &["-iso", "-joliet"]);
    let tree = check_tree(&p, &base_items(), FsKind::Joliet);
    assert_eq!(tree.label, "INGOT_TEST");
    std::fs::remove_file(&p).unwrap();
    let p = make("plain.iso", &src_safe, &["-iso"]);
    check_tree(&p, &iso_safe_items(), FsKind::Iso9660);
    std::fs::remove_file(&p).unwrap();
    let p = make("win.iso", &src_win, &["-udf", "-iso", "-joliet"]);
    let (mode, tree) = iso::detect_mode(&p).unwrap();
    assert_eq!(
        mode,
        IsoMode::Windows {
            arch: WinArch::X64,
            install_image: "sources/install.wim".into(),
            install_size: 70000,
            ui_language: Some("uk-UA".into()),
        }
    );
    check_tree(&p, &windows_items(), tree.unwrap().kind);
    std::fs::remove_file(&p).unwrap();
    for d in [src_udf, src_base, src_safe, src_win] {
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[cfg(target_os = "linux")]
type ToolCase<'a, F> = (&'static str, Vec<F>, &'a PathBuf, Vec<Item>, FsKind);

#[cfg(target_os = "linux")]
#[test]
fn linux_tool_fixtures() {
    let dir = out("linux-tools");
    let src_udf = dir.join("src-udf");
    let src_base = dir.join("src-base");
    let src_safe = dir.join("src-safe");
    let src_deep = dir.join("src-deep");
    let mut deep_items = base_items();
    deep_items.push(Item::file("deep/1/2/3/4/5/6/7/8/9/10/leaf.txt", pattern(50, 91)));
    deep_items.push(Item::file(&format!("{}.bin", "y".repeat(150)), pattern(10, 92)));
    materialize(&src_udf, &udf_items());
    materialize(&src_base, &base_items());
    materialize(&src_safe, &iso_safe_items());
    materialize(&src_deep, &deep_items);
    let s = |p: &Path| p.to_str().unwrap().to_string();
    let iso = |n: &str| dir.join(n);
    if have("genisoimage") {
        let cases: Vec<ToolCase<String>> = vec![
            (
                "geniso-udf.iso",
                vec!["-udf".into(), "-J".into(), "-joliet-long".into(), "-r".into()],
                &src_udf,
                udf_items(),
                FsKind::Udf,
            ),
            (
                "geniso-joliet.iso",
                vec!["-J".into(), "-joliet-long".into(), "-r".into()],
                &src_base,
                base_items(),
                FsKind::Joliet,
            ),
            ("geniso-rr.iso", vec!["-r".into()], &src_deep, deep_items.clone(), FsKind::Iso9660),
            ("geniso-plain.iso", vec![], &src_safe, iso_safe_items(), FsKind::Iso9660),
        ];
        for (name, flags, src, items, kind) in cases {
            let out = iso(name);
            let mut args: Vec<String> = vec!["-quiet".into(), "-V".into(), "INGOT_TEST".into(), "-o".into(), s(&out)];
            args.extend(flags);
            args.push(s(src));
            let args: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
            assert!(run("genisoimage", &args));
            let tree = check_tree_rr(&out, &items, kind);
            assert_eq!(tree.label, "INGOT_TEST", "{name}");
            println!("{name}: {:?}, {} files, {} dirs", tree.kind, tree.files.len(), tree.dirs.len());
            std::fs::remove_file(&out).unwrap();
        }
    }
    if have("xorriso") {
        let cases: Vec<ToolCase<&str>> = vec![
            ("xorriso-joliet.iso", vec!["-r", "-J", "-joliet-long"], &src_base, base_items(), FsKind::Joliet),
            ("xorriso-rr.iso", vec!["-r"], &src_deep, deep_items.clone(), FsKind::Iso9660),
            ("xorriso-plain.iso", vec![], &src_safe, iso_safe_items(), FsKind::Iso9660),
        ];
        for (name, flags, src, items, kind) in cases {
            let out = iso(name);
            let o = s(&out);
            let sp = s(src);
            let mut args = vec!["-as", "mkisofs", "-quiet", "-V", "INGOT_TEST", "-o", o.as_str()];
            args.extend(flags);
            args.push(sp.as_str());
            assert!(run("xorriso", &args));
            let tree = check_tree_rr(&out, &items, kind);
            println!("{name}: {:?}, {} files, {} dirs", tree.kind, tree.files.len(), tree.dirs.len());
            std::fs::remove_file(&out).unwrap();
        }
    }
    if have("mkudffs") {
        let label = "Тест ü label";
        for rev in ["1.02", "1.50", "2.00", "2.01"] {
            for media in ["hd", "dvdrw", "cdrw", "dvdram"] {
                let out = iso(&format!("mkudffs-{rev}-{media}.img"));
                let _ = std::fs::remove_file(&out);
                let o = s(&out);
                let lab = format!("--label={label}");
                let r = format!("--udfrev={rev}");
                let m = format!("--media-type={media}");
                let ok = Command::new("mkudffs")
                    .args(["--utf8", "--new-file", "-b", "2048", &m, &r, &lab, &o, "4096"])
                    .output()
                    .unwrap();
                if !ok.status.success() {
                    assert_ne!(media, "hd", "mkudffs {rev} hd failed: {}", String::from_utf8_lossy(&ok.stderr));
                    println!("mkudffs {rev} {media}: not supported ({})", String::from_utf8_lossy(&ok.stderr).trim());
                    continue;
                }
                let tree =
                    iso::read_tree(&File::open(&out).unwrap()).unwrap_or_else(|e| panic!("mkudffs {rev} {media}: {e}"));
                assert_eq!(tree.kind, FsKind::Udf);
                assert_eq!(tree.label, label, "mkudffs {rev} {media}");
                assert!(tree.files.is_empty() && tree.dirs.is_empty(), "mkudffs {rev} {media}: {tree:?}");
                println!("mkudffs {rev} {media}: ok");
                std::fs::remove_file(&out).unwrap();
            }
        }
        for (rev, media) in [("2.50", "dvdr"), ("2.60", "bdr"), ("2.01", "cdr")] {
            let out = iso(&format!("mkudffs-{rev}-{media}.img"));
            let _ = std::fs::remove_file(&out);
            let o = s(&out);
            let r = format!("--udfrev={rev}");
            let m = format!("--media-type={media}");
            let st = Command::new("mkudffs").args(["--new-file", "-b", "2048", &m, &r, &o, "4096"]).output().unwrap();
            assert!(st.status.success(), "mkudffs {rev} {media}: {}", String::from_utf8_lossy(&st.stderr));
            let msg = image_err(iso::read_tree(&File::open(&out).unwrap()));
            assert!(msg.contains("virtual allocation table"), "mkudffs {rev} {media}: {msg}");
            println!("mkudffs {rev} {media}: refused as VAT");
            std::fs::remove_file(&out).unwrap();
        }
    }
    for d in [src_udf, src_base, src_safe, src_deep] {
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[cfg(target_os = "linux")]
fn check_tree_rr(image: &Path, items: &[Item], kind: FsKind) -> IsoTree {
    let f = File::open(image).unwrap();
    let tree = iso::read_tree(&f).unwrap();
    if tree.dirs.iter().any(|d| d == "rr_moved") {
        let mut with = items.to_vec();
        with.push(Item::dir("rr_moved"));
        return check_tree(image, &with, kind);
    }
    check_tree(image, items, kind)
}

fn sha256_stream(mut r: impl Read) -> ([u8; 32], u64) {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut total = 0u64;
    loop {
        let n = r.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        total += n as u64;
        h.update(&buf[..n]);
    }
    (h.finalize().into(), total)
}

struct DataReader<'a> {
    data: &'a Data,
    pos: u64,
}

impl Read for DataReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = (self.data.len() - self.pos).min(out.len() as u64) as usize;
        self.data.read(self.pos, &mut out[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

#[test]
#[ignore]
fn big_sparse_file_over_4gib() {
    let dir = out("big");
    let len = (5u64 << 30) + 12345;
    let marks = vec![
        (0u64, pattern(4096, 101)),
        ((1 << 30) - 3, pattern(10, 102)),
        ((4u64 << 30) - 5, pattern(4096, 103)),
        (len - 100, pattern(100, 104)),
    ];
    let data = Data::Sparse { len, marks: marks.clone() };
    let (want, _) = sha256_stream(DataReader { data: &data, pos: 0 });
    let items = vec![Item { path: "sources/install.wim".into(), data: Some(data.clone()) }];

    let max_blocks = ((1u64 << 30) - 2048) / 2048;
    for (name, ad) in [("udf-long", Ad::Long), ("udf-short", Ad::Short)] {
        let path = dir.join(format!("{name}.iso"));
        build_udf(&path, &items, &UdfOpts { ad, extent_blocks: max_blocks, gap: 1, ..UdfOpts::default() });
        let f = File::open(&path).unwrap();
        let tree = iso::read_tree(&f).unwrap();
        let file = tree.find("sources/install.wim").unwrap();
        assert_eq!(file.size, len);
        assert_eq!(file.extents.len() as u64, len.div_ceil(max_blocks * 2048), "{name}");
        let (got, n) = sha256_stream(iso::open_reader(Arc::new(File::open(&path).unwrap()), file.clone()));
        assert_eq!(n, len);
        assert_eq!(got, want, "{name}");
        println!("{name}: {} extents, hash ok", file.extents.len());
        std::fs::remove_file(&path).unwrap();
    }

    let path = dir.join("iso9660-multi.iso");
    build_iso9660_multi(&path, "INSTALL.WIM", &data, 0xFFFF_F800, IsoHostile::None);
    let tree = iso::read_tree(&File::open(&path).unwrap()).unwrap();
    let file = &tree.files[0];
    assert_eq!(file.size, len);
    assert_eq!(file.extents.len(), 2);
    let (got, _) = sha256_stream(iso::open_reader(Arc::new(File::open(&path).unwrap()), file.clone()));
    assert_eq!(got, want);
    std::fs::remove_file(&path).unwrap();

    if cfg!(target_os = "linux") {
        let src = dir.join("src");
        let _ = std::fs::remove_dir_all(&src);
        std::fs::create_dir_all(src.join("sources")).unwrap();
        let big = src.join("sources/install.wim");
        let tool_len = (4u64 << 30) + 4097;
        let tool_data = Data::Sparse { len: tool_len, marks: marks[..3].to_vec() };
        let f = File::create(&big).unwrap();
        f.set_len(tool_len).unwrap();
        for (at, b) in &marks[..3] {
            f.write_all_at(b, *at).unwrap();
        }
        drop(f);
        let (tool_want, _) = sha256_stream(DataReader { data: &tool_data, pos: 0 });
        let s = src.to_str().unwrap().to_string();
        let runs: Vec<(&str, &str, Vec<&str>)> = vec![
            ("genisoimage", "geniso-udf.iso", vec!["-quiet", "-udf", "-allow-limited-size"]),
            ("xorriso", "xorriso-l3.iso", vec!["-as", "mkisofs", "-quiet", "-iso-level", "3", "-r", "-J"]),
        ];
        for (tool, name, flags) in runs {
            if !have(tool) {
                continue;
            }
            let out_path = dir.join(name);
            let o = out_path.to_str().unwrap().to_string();
            let mut args = flags.clone();
            args.extend_from_slice(&["-o", o.as_str(), s.as_str()]);
            if !run(tool, &args) {
                continue;
            }
            let tree = iso::read_tree(&File::open(&out_path).unwrap()).unwrap();
            let file = tree.find("sources/install.wim").unwrap();
            assert_eq!(file.size, tool_len, "{name}");
            let (got, _) = sha256_stream(iso::open_reader(Arc::new(File::open(&out_path).unwrap()), file.clone()));
            assert_eq!(got, tool_want, "{name}");
            println!("{name}: {:?}, {} extents, hash ok", tree.kind, file.extents.len());
            std::fs::remove_file(&out_path).unwrap();
        }
        std::fs::remove_dir_all(&src).unwrap();
    }
}

fn seven_zip_listing(path: &Path) -> (BTreeMap<String, u64>, BTreeSet<String>) {
    let list = Command::new("7z").args(["l", "-slt", "-ba"]).arg(path).output().unwrap();
    let text = String::from_utf8_lossy(&list.stdout);
    if !list.status.success() {
        println!(
            "note: 7z l reports problems with {}: {}",
            path.display(),
            String::from_utf8_lossy(&list.stderr).trim()
        );
    }
    let mut files = BTreeMap::new();
    let mut dirs = BTreeSet::new();
    let (mut p, mut size, mut folder) = (String::new(), 0u64, false);
    for line in text.lines().chain(std::iter::once("")) {
        if let Some(v) = line.strip_prefix("Path = ") {
            p = v.to_string();
        } else if let Some(v) = line.strip_prefix("Size = ") {
            size = v.parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("Folder = ") {
            folder = v == "+";
        } else if line.is_empty() && !p.is_empty() {
            if folder {
                dirs.insert(p.clone());
            } else {
                files.insert(p.clone(), size);
            }
            p.clear();
            size = 0;
            folder = false;
        }
    }
    (files, dirs)
}

fn compare_with_7z(path: &Path, tree: &IsoTree, extract_to: &Path) {
    let (z_files, z_dirs) = seven_zip_listing(path);
    let ours: BTreeMap<String, u64> = tree.files.iter().map(|f| (f.path.clone(), f.size)).collect();
    assert_eq!(ours, z_files, "{}: file list and sizes differ from 7z", path.display());
    assert_eq!(
        tree.dirs.iter().cloned().collect::<BTreeSet<_>>(),
        z_dirs,
        "{}: directories differ from 7z",
        path.display()
    );
    let _ = std::fs::remove_dir_all(extract_to);
    let st = Command::new("7z")
        .args(["x", "-y", "-bd"])
        .arg(format!("-o{}", extract_to.display()))
        .arg(path)
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&st.stdout), String::from_utf8_lossy(&st.stderr));
    let unsupported: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("ERROR: Unsupported Method : "))
        .map(|p| p.trim().to_string())
        .collect();
    if !st.status.success() {
        println!("note: 7z x reports problems with {}", path.display());
    }
    let shared = Arc::new(File::open(path).unwrap());
    let mut compared = 0;
    for file in &tree.files {
        if unsupported.contains(&file.path) {
            println!("note: 7z cannot extract {} ({}), only its listing was compared", file.path, path.display());
            continue;
        }
        let (ours, n) = sha256_stream(iso::open_reader(shared.clone(), file.clone()));
        assert_eq!(n, file.size);
        let extracted = File::open(extract_to.join(&file.path))
            .unwrap_or_else(|e| panic!("{}: 7z did not extract {}: {e}\n{text}", path.display(), file.path));
        let (theirs, _) = sha256_stream(extracted);
        assert_eq!(ours, theirs, "{}: {} differs from 7z", path.display(), file.path);
        compared += 1;
    }
    assert!(compared > 0 || tree.files.is_empty());
    std::fs::remove_dir_all(extract_to).unwrap();
}

#[test]
#[ignore]
fn synthetic_images_match_7z() {
    if !have("7z") {
        return;
    }
    let dir = out("synthetic-7z");
    let items = udf_items();
    for (name, mut opts) in variants() {
        if opts.ad == Ad::Ext {
            println!("note: 7z cannot read extended allocation descriptors, {name} is checked with long ones");
            opts.ad = Ad::Long;
        }
        if opts.metadata {
            println!("note: 7z needs the metadata file in one extent, {name} is checked with a contiguous one");
            opts.meta_single_run = true;
        }
        if !opts.anchor_256 || opts.strategy4096 {
            println!(
                "note: 7z reads only the anchor at sector 256 and no indirect entries, {name} is checked without them"
            );
            opts.anchor_256 = true;
            opts.strategy4096 = false;
        }
        let path = dir.join(format!("{name}.iso"));
        build_udf(&path, &items, &opts);
        let tree = iso::read_tree(&File::open(&path).unwrap()).unwrap();
        compare_with_7z(&path, &tree, &dir.join("x"));
        println!("{name}: matches 7z");
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
#[ignore]
fn real_iso_matches_7z() {
    let Ok(path) = std::env::var("INGOT_ISO") else {
        println!("INGOT_ISO is not set; skipped");
        return;
    };
    if !have("7z") {
        return;
    }
    let path = PathBuf::from(path);
    let f = File::open(&path).unwrap();
    let t0 = std::time::Instant::now();
    let tree = iso::read_tree(&f).unwrap();
    println!(
        "read_tree: {:?} {:?} {} files {} dirs in {:?}",
        tree.kind,
        tree.label,
        tree.files.len(),
        tree.dirs.len(),
        t0.elapsed()
    );
    let (mode, _) = iso::detect_mode(&path).unwrap();
    println!("mode: {mode:?}");
    let t0 = std::time::Instant::now();
    compare_with_7z(&path, &tree, &out("real-7z"));
    println!("all {} files byte-identical to 7z extraction ({:?})", tree.files.len(), t0.elapsed());
}
