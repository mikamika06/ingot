#![allow(dead_code)]

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

use ingot_core::{Destination, FlashOptions, Policy, Report, guard, image};
use sha2::{Digest, Sha256};

pub const MAX_RAM_DISK: u64 = 2 << 30;

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

pub fn out_dir(sub: &str) -> PathBuf {
    let d = workspace().join("test-out").join(sub);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn images_dir() -> PathBuf {
    let d = workspace().join("test-images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn registry() -> PathBuf {
    let d = workspace().join("target");
    std::fs::create_dir_all(&d).unwrap();
    d.join("ingot-test-ramdisks.txt")
}

pub struct RamDisk {
    pub node: String,
    pub raw: String,
    pub bytes: u64,
}

impl RamDisk {
    pub fn new(bytes: u64) -> RamDisk {
        assert!(bytes > 0 && bytes <= MAX_RAM_DISK, "RAM disks are limited to 2 GiB");
        assert_eq!(bytes % 512, 0);
        let out = Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nomount", &format!("ram://{}", bytes / 512)])
            .stderr(Stdio::null())
            .output()
            .expect("hdiutil attach");
        assert!(out.status.success(), "hdiutil attach failed");
        let text = String::from_utf8_lossy(&out.stdout);
        let node = text.split_whitespace().next().expect("device node").to_string();
        assert!(node.starts_with("/dev/disk") && node[9..].bytes().all(|b| b.is_ascii_digit()), "unexpected node {node}");
        let disk = RamDisk { raw: node.replace("/dev/disk", "/dev/rdisk"), node, bytes };
        let mut f = OpenOptions::new().create(true).append(true).open(registry()).unwrap();
        writeln!(f, "{}", disk.node).unwrap();
        disk
    }

    pub fn id(&self) -> String {
        self.node.trim_start_matches("/dev/").to_string()
    }

    pub fn read_prefix(&self, len: u64) -> Vec<u8> {
        let f = File::open(&self.raw).unwrap();
        let padded = len.div_ceil(512) * 512;
        let mut out = vec![0u8; padded as usize];
        let mut off = 0usize;
        while off < out.len() {
            let n = (out.len() - off).min(1 << 20);
            f.read_exact_at(&mut out[off..off + n], off as u64).unwrap();
            off += n;
        }
        out
    }

    pub fn sha256_prefix(&self, len: u64) -> ([u8; 32], Vec<u8>) {
        let f = File::open(&self.raw).unwrap();
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 4 << 20];
        let mut off = 0u64;
        let mut tail = Vec::new();
        while off < len {
            let want = (len - off).min(buf.len() as u64);
            let read_len = want.div_ceil(512) * 512;
            f.read_exact_at(&mut buf[..read_len as usize], off).unwrap();
            h.update(&buf[..want as usize]);
            if want < read_len {
                tail = buf[want as usize..read_len as usize].to_vec();
            }
            off += want;
        }
        (h.finalize().into(), tail)
    }
}

impl Drop for RamDisk {
    fn drop(&mut self) {
        for attempt in 0..6 {
            let mut cmd = Command::new("/usr/bin/hdiutil");
            cmd.arg("detach");
            if attempt >= 3 {
                cmd.arg("-force");
            }
            let ok = cmd.arg(&self.node).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
            if ok {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        if let Ok(text) = std::fs::read_to_string(registry()) {
            let rest: Vec<&str> = text.lines().filter(|l| *l != self.node).collect();
            let _ = std::fs::write(registry(), rest.iter().map(|l| format!("{l}\n")).collect::<String>());
        }
    }
}

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

pub fn image_bytes_block(index: u64, seed: u64, out: &mut [u8]) {
    let mut r = Xorshift((index + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed | 1);
    match r.next() % 32 {
        0 => {
            for chunk in out.chunks_mut(8) {
                let v = r.next().to_le_bytes();
                chunk.copy_from_slice(&v[..chunk.len()]);
            }
        }
        1..=12 => out.fill(0),
        _ => {
            let text = format!("ingot test image block {index} seed {seed} ");
            for (i, b) in out.iter_mut().enumerate() {
                *b = text.as_bytes()[i % text.len()];
            }
        }
    }
}

fn unique_tmp(path: &Path) -> PathBuf {
    let tag = format!("{:?}", std::thread::current().id()).replace(|c: char| !c.is_ascii_alphanumeric(), "");
    let name = format!("{}.{}-{}.partial", path.file_name().unwrap().to_string_lossy(), std::process::id(), tag);
    path.with_file_name(name)
}

pub fn make_image(path: &Path, size: u64, seed: u64) {
    if let Ok(m) = std::fs::metadata(path) {
        if m.len() == size {
            return;
        }
    }
    let tmp = unique_tmp(path);
    let mut w = BufWriter::with_capacity(4 << 20, File::create(&tmp).unwrap());
    let mut block = vec![0u8; 64 << 10];
    let mut written = 0u64;
    let mut index = 0u64;
    while written < size {
        image_bytes_block(index, seed, &mut block);
        let n = (size - written).min(block.len() as u64) as usize;
        w.write_all(&block[..n]).unwrap();
        written += n as u64;
        index += 1;
    }
    w.flush().unwrap();
    drop(w);
    std::fs::rename(tmp, path).unwrap();
}

pub fn sha256_file(path: &Path) -> [u8; 32] {
    let mut f = File::open(path).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.finalize().into()
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Raw,
    Gz,
    XzMt,
    XzSingle,
    Zst,
    Bz2,
    ZipDeflate,
    ZipStored,
}

pub const ALL_KINDS: [Kind; 8] =
    [Kind::Raw, Kind::Gz, Kind::XzMt, Kind::XzSingle, Kind::Zst, Kind::Bz2, Kind::ZipDeflate, Kind::ZipStored];

fn run_to_file(program: &str, args: &[&str], out: &Path) {
    let f = File::create(out).unwrap();
    let st = Command::new(program).args(args).stdout(f).status().unwrap();
    assert!(st.success(), "{program} {args:?} failed");
}

pub fn compressed(raw: &Path, kind: Kind) -> PathBuf {
    let name = raw.file_name().unwrap().to_string_lossy().to_string();
    let dir = raw.parent().unwrap();
    let r = raw.to_str().unwrap();
    let (out, build): (PathBuf, Box<dyn Fn(&Path)>) = match kind {
        Kind::Raw => return raw.to_path_buf(),
        Kind::Gz => (dir.join(format!("{name}.gz")), Box::new(move |o: &Path| run_to_file("gzip", &["-1", "-c", r], o))),
        Kind::XzMt => (
            dir.join(format!("{name}.mt.xz")),
            Box::new(move |o: &Path| run_to_file("xz", &["-T4", "--block-size=8MiB", "-1", "-c", r], o)),
        ),
        Kind::XzSingle => (dir.join(format!("{name}.xz")), Box::new(move |o: &Path| run_to_file("xz", &["-T1", "-1", "-c", r], o))),
        Kind::Zst => (dir.join(format!("{name}.zst")), Box::new(move |o: &Path| run_to_file("zstd", &["-q", "-T4", "-3", "-c", r], o))),
        Kind::Bz2 => (dir.join(format!("{name}.bz2")), Box::new(move |o: &Path| run_to_file("bzip2", &["-1", "-c", r], o))),
        Kind::ZipDeflate => (
            dir.join(format!("{name}.zip")),
            Box::new(move |o: &Path| {
                let _ = std::fs::remove_file(o);
                let st = Command::new("zip").args(["-1", "-q", "-j", o.to_str().unwrap(), r]).status().unwrap();
                assert!(st.success());
            }),
        ),
        Kind::ZipStored => (
            dir.join(format!("{name}.stored.zip")),
            Box::new(move |o: &Path| {
                let _ = std::fs::remove_file(o);
                let st = Command::new("zip").args(["-0", "-q", "-j", o.to_str().unwrap(), r]).status().unwrap();
                assert!(st.success());
            }),
        ),
    };
    let fresh = match (std::fs::metadata(&out), std::fs::metadata(raw)) {
        (Ok(o), Ok(s)) => o.len() > 0 && o.modified().unwrap() >= s.modified().unwrap(),
        _ => false,
    };
    if !fresh {
        let tmp = unique_tmp(&out);
        build(&tmp);
        std::fs::rename(&tmp, &out).unwrap();
    }
    out
}

pub fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

pub fn flash_to_file(image: &Path, out: &Path) -> Report {
    let info = image::inspect(image).unwrap();
    let dest = Destination::file(out).unwrap();
    let cancel = no_cancel();
    ingot_core::flash(&info, &dest, &FlashOptions { eject: false, ..Default::default() }, &cancel, &mut |_| {}).unwrap()
}

pub fn flash_to_ram(image: &Path, disk: &RamDisk) -> Report {
    let info = image::inspect(image).unwrap();
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    assert_eq!(approved.drive().kind, ingot_core::DriveKind::RamDisk);
    let dest = Destination::device(approved);
    let cancel = no_cancel();
    ingot_core::flash(&info, &dest, &FlashOptions { eject: false, ..Default::default() }, &cancel, &mut |_| {}).unwrap()
}
