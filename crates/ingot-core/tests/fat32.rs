use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use ingot_core::Error;
use ingot_core::fat32::{self, FatFile, FatInput, FatLayout, OpenFile};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const CHUNK: usize = 4 << 20;

fn out_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-out/fat32");
    fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

struct Pattern {
    state: u64,
    left: u64,
}

impl Read for Pattern {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.left) as usize;
        for b in &mut buf[..n] {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            *b = (self.state >> 24) as u8;
        }
        self.left -= n as u64;
        Ok(n)
    }
}

fn pattern(i: usize, size: u64) -> Pattern {
    Pattern { state: 0x9e37_79b9_7f4a_7c15 ^ (i as u64 + 1).wrapping_mul(0x0100_0000_01b3), left: size }
}

fn fill(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

fn fixed_time() -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_798_000_000)
}

const LONG_NAME: &str = "a very long file name with spaces that needs several long name entries and keeps going until it is quite long.data";

fn sample_input() -> FatInput {
    let mut files: Vec<FatFile> = Vec::new();
    let mut add = |p: String, size: u64| files.push(FatFile { path: p, size });
    add("EFI/BOOT/BOOTX64.EFI".into(), 9_000);
    add("EFI/Microsoft/Boot/BCD".into(), 16_384);
    add("EFI/Microsoft/Boot/Fonts/segoe_slboot.ttf".into(), 5_000);
    add("bootmgr".into(), 7_777);
    add("bootmgr.efi".into(), 12_000);
    add("setup.exe".into(), 3_333);
    add("autorun.inf".into(), 128);
    add("README.TXT".into(), 50);
    add("notes.txt".into(), 10);
    add("CHANGES.md".into(), 20);
    add("boot.EFI".into(), 30);
    add("Mixed.Txt".into(), 40);
    add("Привіт ü.txt".into(), 77);
    add("日本語のファイル名.txt".into(), 88);
    add("😀 smile.txt".into(), 99);
    add(LONG_NAME.into(), 1000);
    add("x".repeat(255), 1);
    add("name.with.many.dots.tar.gz".into(), 5);
    add(".hidden".into(), 6);
    add("Some+Plus,Comma;Semi=Eq[Br].txt".into(), 7);
    add("empty.txt".into(), 0);
    add("sources/boot.wim".into(), 100_000);
    add("sources/install.swm".into(), 300_001);
    add("sources/install2.swm".into(), 200_000);
    for cs in [512u64, 1024, 2048, 4096, 8192, 16384, 32768] {
        for (tag, size) in
            [("a", cs - 1), ("b", cs), ("c", cs + 1), ("d", 2 * cs - 1), ("e", 2 * cs), ("f", 2 * cs + 1)]
        {
            add(format!("sizes/{cs}_{tag}.bin"), size);
        }
    }
    add("a/b/c/d/e/f/g/h/deep file.txt".into(), 123);
    for i in 0..3000u64 {
        let name =
            if i % 2 == 0 { format!("many/Long File Name Number {i:04}.bin") } else { format!("many/F{i:04}.DAT") };
        add(name, (i * 37) % 700);
    }
    add("many/zero.bin".into(), 0);
    FatInput {
        label: "CCCOMA_X64FRE_EN-US_DV9".into(),
        files,
        dirs: vec!["empty dir".into(), "EMPTY2".into(), "a/b/empty inside".into(), "/EFI/BOOT/".into()],
        time: Some(fixed_time()),
    }
}

fn small_input() -> FatInput {
    FatInput {
        label: "Small".into(),
        files: vec![
            FatFile { path: "one.bin".into(), size: 5000 },
            FatFile { path: "dir/Two Long Name.bin".into(), size: 70_000 },
            FatFile { path: "dir/three.bin".into(), size: 1 },
        ],
        dirs: vec![],
        time: Some(fixed_time()),
    }
}

fn opener(input: &FatInput) -> OpenFile {
    let sizes: Vec<u64> = input.files.iter().map(|f| f.size).collect();
    Box::new(move |i| Ok(Box::new(pattern(i, sizes[i])) as Box<dyn Read + Send>))
}

fn expected(input: &FatInput) -> BTreeMap<String, Option<usize>> {
    let mut m = BTreeMap::new();
    let add_dirs = |m: &mut BTreeMap<String, Option<usize>>, path: &str| {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        for k in 1..=parts.len() {
            m.insert(parts[..k].join("/"), None);
        }
    };
    for d in &input.dirs {
        add_dirs(&mut m, d);
    }
    for (i, f) in input.files.iter().enumerate() {
        if let Some((parent, _)) = f.path.rsplit_once('/') {
            add_dirs(&mut m, parent);
        }
        m.insert(f.path.trim_start_matches('/').to_string(), Some(i));
    }
    m
}

struct Img {
    path: PathBuf,
    layout: FatLayout,
}

impl Drop for Img {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn compose(name: &str, disk: u64, block: u32, input: &FatInput, open: OpenFile, garbage: bool) -> (Img, f64) {
    let layout = fat32::plan(input, disk, block).unwrap();
    let path = out_dir().join(name);
    let _ = fs::remove_file(&path);
    let f = OpenOptions::new().create_new(true).read(true).write(true).open(&path).unwrap();
    f.set_len(disk).unwrap();
    let img = Img { path, layout };
    if garbage {
        let junk: Vec<u8> = (0..MIB as usize).map(|i| (i as u8).wrapping_mul(31) ^ 0xa5).collect();
        let head = disk.min(img.layout.write_len + 16 * MIB);
        let mut off = 0;
        while off < head {
            f.write_all_at(&junk[..(head - off).min(MIB) as usize], off).unwrap();
            off += MIB;
        }
        let mut off = disk - 2 * MIB;
        while off < disk {
            f.write_all_at(&junk, off).unwrap();
            off += MIB;
        }
        f.write_all_at(b"EFI PART", block as u64).unwrap();
        f.write_all_at(b"EFI PART", disk - block as u64).unwrap();
    }
    let t = Instant::now();
    let mut s = fat32::stream(&img.layout, input, open);
    let mut buf = vec![0u8; CHUNK];
    let mut pos = 0u64;
    loop {
        let n = fill(&mut *s, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        if garbage || buf[..n].iter().any(|&b| b != 0) {
            f.write_all_at(&buf[..n], pos).unwrap();
        }
        pos += n as u64;
    }
    let secs = t.elapsed().as_secs_f64();
    assert_eq!(pos, img.layout.write_len);
    let (off, len) = img.layout.tail_wipe.expect("tail wipe");
    assert_eq!(off + len, disk);
    assert!(len >= MIB || off == img.layout.write_len);
    assert_eq!(off % block as u64, 0);
    assert!(off >= img.layout.write_len);
    let zeros = vec![0u8; MIB as usize];
    let mut o = off;
    while o < disk {
        let n = (disk - o).min(MIB);
        f.write_all_at(&zeros[..n as usize], o).unwrap();
        o += n;
    }
    (img, secs)
}

fn le16(b: &[u8], o: usize) -> u64 {
    u16::from_le_bytes([b[o], b[o + 1]]) as u64
}

fn le32(b: &[u8], o: usize) -> u64 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64
}

fn read_at(f: &File, off: u64, len: usize) -> Vec<u8> {
    let mut v = vec![0u8; len];
    f.read_exact_at(&mut v, off).unwrap();
    v
}

fn short_label(label: &str) -> [u8; 11] {
    let mut l = [b' '; 11];
    l[..label.len()].copy_from_slice(label.as_bytes());
    l
}

struct RawEntry {
    long: Option<String>,
    short: [u8; 11],
    attr: u8,
    case: u8,
}

fn chain(f: &File, l: &FatLayout, first: u64) -> Vec<u8> {
    let fat = l.partition_offset + l.reserved_sectors as u64 * l.sector_size as u64;
    let mut out = Vec::new();
    let mut c = first;
    loop {
        out.extend(read_at(f, l.data_offset + (c - 2) * l.cluster_size as u64, l.cluster_size as usize));
        let next = le32(&read_at(f, fat + c * 4, 4), 0) & 0x0fff_ffff;
        if next >= 0x0fff_fff8 {
            return out;
        }
        assert_eq!(next, c + 1, "chains are contiguous");
        c = next;
    }
}

fn raw_dir(bytes: &[u8]) -> Vec<RawEntry> {
    let mut out = Vec::new();
    let mut lfn: Vec<(u8, u8, Vec<u16>)> = Vec::new();
    for e in bytes.chunks(32) {
        if e[0] == 0 {
            break;
        }
        if e[11] == 0x0f {
            let mut units = Vec::new();
            for o in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
                units.push(u16::from_le_bytes([e[o], e[o + 1]]));
            }
            lfn.push((e[0], e[13], units));
            continue;
        }
        let short: [u8; 11] = e[..11].try_into().unwrap();
        let long = if lfn.is_empty() {
            None
        } else {
            let sum = short.iter().fold(0u8, |s, &b| s.rotate_right(1).wrapping_add(b));
            let n = lfn.len();
            assert_eq!(lfn[0].0, 0x40 | n as u8);
            let mut units = Vec::new();
            for (k, (ord, cs, u)) in lfn.iter().rev().enumerate() {
                assert_eq!(*cs, sum, "LFN checksum");
                assert_eq!(*ord & 0x3f, k as u8 + 1);
                units.extend_from_slice(u);
            }
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            assert!(units[end..].iter().skip(1).all(|&u| u == 0xffff));
            lfn.clear();
            Some(String::from_utf16(&units[..end]).unwrap())
        };
        out.push(RawEntry { long, short, attr: e[11], case: e[12] });
    }
    assert!(lfn.is_empty());
    out
}

fn check_raw(img: &Img, input: &FatInput) {
    let l = &img.layout;
    let f = File::open(&img.path).unwrap();
    let bs = l.block_size as u64;
    let ss = l.sector_size as usize;
    let mbr = read_at(&f, 0, 512);
    assert_eq!(&mbr[510..], &[0x55, 0xaa]);
    assert_eq!(le32(&mbr, 440), l.disk_signature as u64);
    assert_eq!(mbr[446], 0x80);
    assert_eq!(mbr[450], 0x0c);
    assert_eq!(le32(&mbr, 454), l.partition_offset / bs);
    assert_eq!(le32(&mbr, 458), l.partition_size / bs);
    assert!(mbr[462..510].iter().all(|&b| b == 0));
    assert!(read_at(&f, bs, 512).iter().all(|&b| b == 0), "stale primary GPT is gone");
    assert!(read_at(&f, l.disk_size - bs, bs as usize).iter().all(|&b| b == 0), "stale backup GPT is gone");
    let boot = read_at(&f, l.partition_offset, ss);
    assert_eq!(&boot[510..512], &[0x55, 0xaa]);
    assert_eq!(le16(&boot, 11), l.sector_size as u64);
    assert_eq!(boot[13] as u32 * l.sector_size, l.cluster_size);
    assert_eq!(le16(&boot, 14), l.reserved_sectors as u64);
    assert!(l.reserved_sectors >= 32);
    assert_eq!(boot[16], 2);
    assert_eq!(boot[21], 0xf8);
    assert_eq!(le32(&boot, 28), l.partition_offset / l.sector_size as u64);
    assert_eq!(le32(&boot, 32), l.partition_size / l.sector_size as u64);
    assert_eq!(le32(&boot, 36), l.fat_sectors as u64);
    assert_eq!(le32(&boot, 44), 2);
    assert_eq!(le16(&boot, 48), 1);
    assert_eq!(le16(&boot, 50), 6);
    assert_eq!(le32(&boot, 67), l.volume_id as u64);
    assert_eq!(&boot[71..82], &short_label(&l.label));
    assert_eq!(&boot[82..90], b"FAT32   ");
    assert_eq!(read_at(&f, l.partition_offset + 6 * ss as u64, ss), boot);
    let info = read_at(&f, l.partition_offset + ss as u64, ss);
    assert_eq!(read_at(&f, l.partition_offset + 7 * ss as u64, ss), info);
    assert_eq!(le32(&info, 0), 0x4161_5252);
    assert_eq!(le32(&info, 484), 0x6141_7272);
    assert_eq!(le32(&info, 508), 0xaa55_0000);
    let fat_off = l.partition_offset + l.reserved_sectors as u64 * ss as u64;
    let fat_len = l.fat_sectors as u64 * ss as u64;
    assert_eq!(fat_off + 2 * fat_len, l.data_offset);
    assert_eq!(l.data_offset % l.cluster_size as u64, 0);
    let entries = (l.clusters as u64 + 2) as usize;
    let mut free = 0u64;
    let mut first_free = None;
    let mut used = 0u64;
    let mut off = 0u64;
    while off < fat_len {
        let n = (fat_len - off).min(16 * MIB);
        let a = read_at(&f, fat_off + off, n as usize);
        let b = read_at(&f, fat_off + fat_len + off, n as usize);
        assert!(a == b, "FAT copies differ at {off}");
        for (k, e) in a.chunks(4).enumerate() {
            let idx = (off / 4) as usize + k;
            let v = le32(e, 0);
            if idx == 0 {
                assert_eq!(v, 0x0fff_fff8);
            } else if idx == 1 {
                assert_eq!(v, 0x0fff_ffff);
            } else if idx < entries {
                if v == 0 {
                    free += 1;
                    first_free.get_or_insert(idx as u64);
                } else {
                    used += 1;
                    assert!(v == 0x0fff_ffff || (v == idx as u64 + 1 && v < entries as u64), "FAT[{idx}] = {v:#x}");
                }
            } else {
                assert_eq!(v, 0, "FAT padding entry {idx}");
            }
        }
        off += n;
    }
    assert_eq!(used, l.used_clusters as u64);
    assert_eq!(free, l.clusters as u64 - l.used_clusters as u64);
    assert_eq!(le32(&info, 488), free);
    assert_eq!(le32(&info, 492), first_free.unwrap_or(0xffff_ffff));
    assert_eq!(l.write_len, l.data_offset + l.used_clusters as u64 * l.cluster_size as u64);
    assert!(l.write_len <= l.partition_offset + l.partition_size);

    let root = raw_dir(&chain(&f, l, 2));
    let label = &root[0];
    assert_eq!(label.attr, 0x08);
    assert_eq!(label.short, short_label(&l.label));
    let by_long: HashMap<String, &RawEntry> =
        root.iter().map(|e| (e.long.clone().unwrap_or_else(|| String::from_utf8_lossy(&e.short).into()), e)).collect();
    let plain = |short: &[u8; 11], case: u8| {
        let e =
            root.iter().find(|e| &e.short == short).unwrap_or_else(|| panic!("{:?}", String::from_utf8_lossy(short)));
        assert!(e.long.is_none(), "{:?} has an LFN", String::from_utf8_lossy(short));
        assert_eq!(e.case, case, "{:?}", String::from_utf8_lossy(short));
    };
    plain(b"README  TXT", 0);
    plain(b"NOTES   TXT", 0x18);
    plain(b"CHANGES MD ", 0x10);
    plain(b"BOOT    EFI", 0x08);
    plain(b"BOOTMGR    ", 0x08);
    plain(b"EFI        ", 0);
    assert_eq!(&by_long["Mixed.Txt"].short, b"MIXED   TXT");
    assert_eq!(&by_long[LONG_NAME].short, b"AVERYL~1DAT");
    assert_eq!(&by_long["Привіт ü.txt"].short, b"______~1TXT");
    assert_eq!(&by_long[".hidden"].short, b"HIDDEN~1   ");
    assert_eq!(&by_long["empty dir"].short, b"EMPTYD~1   ");
    let shorts: BTreeSet<[u8; 11]> = root.iter().skip(1).map(|e| e.short).collect();
    assert_eq!(shorts.len(), root.len() - 1, "short names are unique");
    let _ = input;
}

struct Slice {
    f: File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Read for Slice {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.len.saturating_sub(self.pos)) as usize;
        let got = self.f.read_at(&mut buf[..n], self.start + self.pos)?;
        self.pos += got as u64;
        Ok(got)
    }
}

impl Write for Slice {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pos += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Slice {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => (self.pos as i64 + d) as u64,
            SeekFrom::End(d) => (self.len as i64 + d) as u64,
        };
        Ok(self.pos)
    }
}

fn mount(img: &Img) -> fatfs::FileSystem<Slice> {
    let f = File::open(&img.path).unwrap();
    let s = Slice { f, start: img.layout.partition_offset, len: img.layout.partition_size, pos: 0 };
    fatfs::FileSystem::new(s, fatfs::FsOptions::new().update_accessed_date(false)).unwrap()
}

fn same_content(mut got: impl Read, mut want: impl Read, what: &str) {
    let mut a = vec![0u8; 1 << 20];
    let mut b = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = fill(&mut got, &mut a).unwrap();
        let m = fill(&mut want, &mut b).unwrap();
        assert_eq!(n, m, "{what}: length differs after {total} bytes");
        assert!(a[..n] == b[..m], "{what}: bytes differ in the block at {total}");
        if n == 0 {
            return;
        }
        total += n as u64;
    }
}

fn walk(
    dir: &fatfs::Dir<'_, Slice>,
    prefix: &str,
    found: &mut BTreeMap<String, Option<u64>>,
    input: &FatInput,
    index: &HashMap<String, usize>,
) {
    for e in dir.iter() {
        let e = e.unwrap();
        let name = e.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        assert!(!found.contains_key(&path), "{path} listed twice");
        if e.is_dir() {
            found.insert(path.clone(), None);
            walk(&e.to_dir(), &path, found, input, index);
        } else {
            let i = *index.get(&path).unwrap_or_else(|| panic!("unexpected file {path:?}"));
            assert_eq!(e.len(), input.files[i].size, "{path}");
            same_content(e.to_file(), pattern(i, input.files[i].size), &path);
            found.insert(path, Some(e.len()));
        }
    }
}

fn check_fatfs(img: &Img, input: &FatInput) {
    let fs = mount(img);
    assert_eq!(fs.fat_type(), fatfs::FatType::Fat32);
    assert_eq!(fs.volume_id(), img.layout.volume_id);
    assert_eq!(fs.volume_label(), img.layout.label);
    assert_eq!(fs.read_volume_label_from_root_dir().unwrap(), Some(img.layout.label.clone()));
    let st = fs.stats().unwrap();
    assert_eq!(st.total_clusters(), img.layout.clusters);
    assert_eq!(st.cluster_size(), img.layout.cluster_size);
    assert_eq!(st.free_clusters(), img.layout.clusters - img.layout.used_clusters);
    drop(fs);
    check_fatfs_tree(img, input);
    let fs = mount(img);
    let e = fs.root_dir().open_dir("a/b/empty inside").unwrap();
    assert_eq!(e.iter().count(), 2);
}

fn check_fatfs_tree(img: &Img, input: &FatInput) {
    let fs = mount(img);
    let want = expected(input);
    let index: HashMap<String, usize> = want.iter().filter_map(|(p, i)| i.map(|i| (p.clone(), i))).collect();
    let mut found = BTreeMap::new();
    walk(&fs.root_dir(), "", &mut found, input, &index);
    let want_keys: BTreeSet<&String> = want.keys().collect();
    let found_keys: BTreeSet<&String> = found.keys().collect();
    let missing: Vec<_> = want_keys.difference(&found_keys).collect();
    let extra: Vec<_> = found_keys.difference(&want_keys).collect();
    assert!(missing.is_empty() && extra.is_empty(), "missing {missing:?}, extra {extra:?}");
    for (p, kind) in &want {
        assert_eq!(found[p].is_none(), kind.is_none(), "{p}");
    }
}

fn verbose() -> bool {
    std::env::var("INGOT_FAT_VERBOSE").is_ok_and(|v| v == "1")
}

fn tools_required() -> bool {
    std::env::var("INGOT_FAT_TOOLS").is_ok_and(|v| v == "1")
}

fn have(tool: &str) -> bool {
    let ok = Command::new("sh").args(["-c", &format!("command -v {tool}")]).output().is_ok_and(|o| o.status.success());
    if !ok {
        assert!(!tools_required(), "{tool} is required (INGOT_FAT_TOOLS=1) but not installed");
        eprintln!("skipping {tool}: not installed");
    }
    ok
}

fn partition_copy(img: &Img) -> PathBuf {
    let l = &img.layout;
    let path = img.path.with_extension("part");
    let _ = fs::remove_file(&path);
    let mut src = File::open(&img.path).unwrap();
    src.seek(SeekFrom::Start(l.partition_offset)).unwrap();
    let mut dst = OpenOptions::new().create_new(true).write(true).open(&path).unwrap();
    let n = io::copy(&mut src.take(l.write_len - l.partition_offset), &mut dst).unwrap();
    assert_eq!(n, l.write_len - l.partition_offset);
    dst.set_len(l.partition_size).unwrap();
    path
}

fn check_fsck_fat(img: &Img, dosfstools_4g_bug: Option<&str>) {
    if !cfg!(target_os = "linux") || !have("fsck.fat") {
        return;
    }
    let part = partition_copy(img);
    let out = Command::new("fsck.fat").arg("-n").arg("-v").arg(&part).output().unwrap();
    let _ = fs::remove_file(&part);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if verbose() {
        eprintln!("{text}");
    }
    let summary = text.lines().find(|l| l.contains(" files, ") && l.ends_with(" clusters")).expect(&text);
    let counts = summary.rsplit(" files, ").next().unwrap().trim_end_matches(" clusters");
    let (used, total) = counts.split_once('/').unwrap();
    assert_eq!(total.parse::<u32>().unwrap(), img.layout.clusters, "{summary}");
    assert_eq!(used.parse::<u32>().unwrap(), img.layout.used_clusters, "{summary}");
    let known = [
        "fsck.fat ",
        "Checking we can access the last sector",
        "Boot sector contents:",
        "System ID ",
        "Media byte 0xf8",
        "First FAT starts at",
        "Root directory start at cluster 2",
        "Data area starts at",
        "Checking for unused clusters.",
        "Checking free cluster summary.",
    ];
    let mut tolerated = Vec::new();
    if let Some(path) = dosfstools_4g_bug {
        tolerated = vec![
            path.to_string(),
            "File size is 4294967295 bytes, cluster chain length is 0 bytes.".to_string(),
            "Truncating file to 0 bytes.".to_string(),
            "Leaving filesystem unchanged.".to_string(),
        ];
    }
    let mut seen_bug = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line == summary.trim() || known.iter().any(|k| line.starts_with(k)) {
            continue;
        }
        if line.split_whitespace().next().is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        if tolerated.iter().any(|t| t == line) {
            seen_bug = true;
            continue;
        }
        panic!("fsck.fat reported {line:?}:\n{text}");
    }
    assert!(out.status.success() || seen_bug, "fsck.fat failed:\n{text}");
    eprintln!("fsck.fat: {summary}");
}

fn check_mdir(img: &Img, input: &FatInput) {
    if !cfg!(target_os = "linux") || !have("mdir") {
        return;
    }
    let spec = format!("{}@@{}", img.path.display(), img.layout.partition_offset);
    let out = Command::new("mdir").env("LC_ALL", "C.UTF-8").args(["-/", "-b", "-i", &spec, "::"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "mdir failed: {}\n{text}", String::from_utf8_lossy(&out.stderr));
    let listed: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("::/"))
        .map(|l| l.trim_end_matches('/').to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let want: BTreeSet<String> = expected(input)
        .into_keys()
        .map(|p| p.chars().map(|c| if c.len_utf16() == 2 { "__".to_string() } else { c.to_string() }).collect())
        .collect();
    let missing: Vec<_> = want.difference(&listed).collect();
    let extra: Vec<_> = listed.difference(&want).collect();
    assert!(missing.is_empty() && extra.is_empty(), "mdir: missing {missing:?}, extra {extra:?}");
    let out = Command::new("mdir").env("LC_ALL", "C.UTF-8").args(["-/", "-i", &spec, "::"]).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains(&format!("Volume in drive : is {}", img.layout.label)), "{text}");
    if verbose() {
        eprintln!("{text}");
    }
    eprintln!("mdir: {} paths match", listed.len());
}

fn full_check(name: &str, disk: u64, block: u32, garbage: bool) {
    let input = sample_input();
    let (img, secs) = compose(name, disk, block, &input, opener(&input), garbage);
    eprintln!("{name}: {:?}, streamed in {secs:.2}s", img.layout);
    check_raw(&img, &input);
    check_fatfs(&img, &input);
    check_fsck_fat(&img, None);
    check_mdir(&img, &input);
}

#[test]
fn disk_64_mib_over_stale_data() {
    full_check("d64m.img", 64 * MIB, 512, true);
}

#[test]
fn disk_1_gib() {
    full_check("d1g.img", GIB, 512, true);
}

#[test]
fn disk_1_gib_4096_byte_blocks() {
    full_check("d1g-4k.img", GIB, 4096, false);
}

#[test]
fn disk_8_gib() {
    full_check("d8g.img", 8 * GIB, 512, false);
}

#[test]
fn disk_40_gib() {
    full_check("d40g.img", 40 * GIB, 512, false);
}

#[test]
fn directories_that_exactly_fill_clusters_and_no_label() {
    let mut files = Vec::new();
    for i in 0..14 {
        files.push(FatFile { path: format!("full1/F{i:02}.BIN"), size: 512 * (i % 3) });
    }
    for i in 0..30 {
        files.push(FatFile { path: format!("full2/F{i:02}.BIN"), size: 1 + 700 * (i % 2) });
    }
    for i in 0..13 {
        files.push(FatFile { path: format!("R{i:02}.TXT"), size: 3 });
    }
    let input = FatInput { label: "EXACT".into(), files, dirs: vec![], time: Some(fixed_time()) };
    let (img, _) = compose("exact.img", 64 * MIB, 512, &input, opener(&input), true);
    assert_eq!(img.layout.cluster_size, 512);
    let f = File::open(&img.path).unwrap();
    let root = chain(&f, &img.layout, 2);
    assert_eq!(root.len(), 512);
    assert!(root.chunks(32).all(|e| e[0] != 0));
    check_fatfs_tree(&img, &input);
    check_fsck_fat(&img, None);
    check_mdir(&img, &input);
    drop(img);

    let input = FatInput { label: "  ".into(), files: vec![], dirs: vec![], time: None };
    let (img, _) = compose("nolabel.img", 64 * MIB, 512, &input, opener(&input), false);
    assert_eq!(img.layout.label, "");
    assert_eq!(img.layout.used_clusters, 1);
    let fs = mount(&img);
    assert_eq!(fs.volume_label(), "NO NAME");
    assert_eq!(fs.read_volume_label_from_root_dir().unwrap(), None);
    assert_eq!(fs.root_dir().iter().count(), 0);
    drop(fs);
    check_fsck_fat(&img, None);
}

#[test]
fn cluster_sizes_by_disk_size() {
    let input = small_input();
    for (disk, block, cs) in [
        (64 * MIB, 512, 512),
        (GIB, 512, 4096),
        (8 * GIB, 512, 4096),
        (16 * GIB, 512, 8192),
        (32 * GIB, 512, 16384),
        (40 * GIB, 512, 32768),
        (GIB, 4096, 4096),
        (2048 * GIB, 512, 32768),
    ] {
        let l = fat32::plan(&input, disk, block).unwrap();
        assert_eq!(l.cluster_size, cs, "{disk}");
        assert_eq!(l.sector_size, block);
        assert_eq!(l.partition_offset, MIB);
        assert_eq!(l.partition_offset + l.partition_size, disk);
        assert!(l.clusters >= 65_525);
    }
    let l = fat32::plan(&input, 3 * 1024 * GIB, 512).unwrap();
    assert_eq!(l.partition_offset + l.partition_size, 2048 * GIB);
    assert_eq!(l.tail_wipe, Some((3 * 1024 * GIB - MIB, MIB)));
}

#[test]
fn deterministic_output() {
    let input = small_input();
    let digest = || {
        let l = fat32::plan(&input, 256 * MIB, 512).unwrap();
        let mut s = fat32::stream(&l, &input, opener(&input));
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        assert_eq!(all.len() as u64, l.write_len);
        (l.volume_id, l.disk_signature, all)
    };
    let a = digest();
    let b = digest();
    assert!(a == b);
    let mut other = small_input();
    other.time = Some(fixed_time() + Duration::from_secs(2));
    let l = fat32::plan(&other, 256 * MIB, 512).unwrap();
    assert_ne!(l.volume_id, a.0);
}

fn image_err(r: Result<FatLayout, Error>) -> String {
    match r {
        Err(Error::Image(m)) => m,
        Err(e) => panic!("unexpected error {e:?}"),
        Ok(l) => panic!("unexpected success {l:?}"),
    }
}

#[test]
fn refuses_bad_inputs() {
    let base = small_input();
    let with = |files: &[(&str, u64)], dirs: &[&str]| FatInput {
        label: "X".into(),
        files: files.iter().map(|(p, s)| FatFile { path: p.to_string(), size: *s }).collect(),
        dirs: dirs.iter().map(|d| d.to_string()).collect(),
        time: Some(fixed_time()),
    };
    let m = image_err(fat32::plan(&with(&[("README.TXT", 1), ("Readme.txt", 2)], &[]), GIB, 512));
    assert!(m.contains("Readme.txt") && m.contains("README.TXT"), "{m}");
    let m = image_err(fat32::plan(&with(&[("efi/boot/a", 1), ("EFI/boot/b", 2)], &[]), GIB, 512));
    assert!(m.contains("EFI/boot/b"), "{m}");
    let m = image_err(fat32::plan(&with(&[("a", 1), ("a/b", 2)], &[]), GIB, 512));
    assert!(m.contains("a/b"), "{m}");
    let m = image_err(fat32::plan(&with(&[("a/b", 1)], &["A"]), GIB, 512));
    assert!(m.contains("a/b"), "{m}");
    let m = image_err(fat32::plan(&with(&[("x", 1)], &["x"]), GIB, 512));
    assert!(m.contains('x'), "{m}");
    for bad in ["a:b", "what?", "a\\b", "dot.", "space ", "a//b", "../x", "x/./y", "CON", "nul.txt", "tab\t"] {
        let m = image_err(fat32::plan(&with(&[(bad, 1)], &[]), GIB, 512));
        assert!(m.contains("Cannot put"), "{bad}: {m}");
    }
    let m = image_err(fat32::plan(&with(&[("x/y", 1), ("x/y", 2)], &[]), GIB, 512));
    assert!(m.contains("already listed"), "{m}");
    image_err(fat32::plan(&with(&[("dir/", 1)], &[]), GIB, 512));
    let long = "y".repeat(256);
    image_err(fat32::plan(&with(&[(long.as_str(), 1)], &[]), GIB, 512));
    image_err(fat32::plan(&with(&[("", 1)], &[]), GIB, 512));
    let m = image_err(fat32::plan(&base, GIB, 1024));
    assert!(m.contains("1024"), "{m}");
    let m = image_err(fat32::plan(&base, 32 * MIB, 512));
    assert!(m.contains("too small"), "{m}");
    let m = image_err(fat32::plan(&base, 64 * MIB, 4096));
    assert!(m.contains("too small") && m.contains("4096"), "{m}");
    image_err(fat32::plan(&base, GIB + 512, 4096));
}

#[test]
fn file_size_limit() {
    let mut input = small_input();
    input.files.push(FatFile { path: "sources/install.wim".into(), size: 4 * GIB });
    let m = image_err(fat32::plan(&input, 16 * GIB, 512));
    assert!(m.contains("sources/install.wim") && m.contains("4 GiB"), "{m}");
    input.files.last_mut().unwrap().size = 4 * GIB - 1;
    let l = fat32::plan(&input, 16 * GIB, 512).unwrap();
    assert!(l.write_len > 4 * GIB);
}

#[test]
fn too_large_for_the_drive() {
    let input = FatInput {
        label: "BIG".into(),
        files: (0..3).map(|i| FatFile { path: format!("part{i}.swm"), size: 3 * GIB }).collect(),
        dirs: vec![],
        time: Some(fixed_time()),
    };
    match fat32::plan(&input, 8 * GIB, 512) {
        Err(Error::TooLarge { image, capacity }) => {
            assert_eq!(capacity, 8 * GIB);
            assert!(image > 9 * GIB, "{image}");
        }
        other => panic!("{other:?}"),
    }
}

fn drain(s: &mut dyn Read) -> io::Result<u64> {
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0;
    loop {
        let n = fill(s, &mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        total += n as u64;
    }
}

#[test]
fn wrong_source_lengths_fail_the_stream() {
    let input = small_input();
    let l = fat32::plan(&input, 256 * MIB, 512).unwrap();
    for delta in [-1i64, 1, -70_000] {
        let sizes: Vec<u64> = input.files.iter().map(|f| f.size).collect();
        let open: OpenFile = Box::new(move |i| {
            let size = if i == 1 { (sizes[i] as i64 + delta) as u64 } else { sizes[i] };
            Ok(Box::new(pattern(i, size)) as Box<dyn Read + Send>)
        });
        let mut s = fat32::stream(&l, &input, open);
        let err = drain(&mut s).unwrap_err();
        assert!(err.to_string().contains("dir/Two Long Name.bin"), "{err}");
        let again = s.read(&mut [0u8; 16]).unwrap_err();
        assert_eq!(again.kind(), err.kind());
    }
    let open: OpenFile = Box::new(|_| Err(io::Error::new(io::ErrorKind::NotFound, "gone")));
    let err = drain(&mut fat32::stream(&l, &input, open)).unwrap_err();
    assert!(err.to_string().contains("one.bin") && err.to_string().contains("gone"), "{err}");
    let mut changed = input.clone();
    changed.files[0].size += 1;
    let err = drain(&mut fat32::stream(&l, &changed, opener(&changed))).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn odd_read_sizes_give_the_same_bytes() {
    let input = small_input();
    let l = fat32::plan(&input, 256 * MIB, 512).unwrap();
    let mut whole = Vec::new();
    fat32::stream(&l, &input, opener(&input)).read_to_end(&mut whole).unwrap();
    let mut s = fat32::stream(&l, &input, opener(&input));
    let mut pieces = Vec::new();
    let mut k = 0usize;
    loop {
        let len = [1usize, 3, 4093, 7, 65_537, 2, 1 << 20][k % 7];
        k += 1;
        let mut b = vec![0u8; len];
        let n = s.read(&mut b).unwrap();
        if n == 0 {
            break;
        }
        pieces.extend_from_slice(&b[..n]);
    }
    assert!(pieces == whole);
}

fn largest_input() -> (FatInput, OpenFile) {
    let mut input = small_input();
    input.files.push(FatFile { path: "sources/install.swm".into(), size: 4 * GIB - 1 });
    let sizes: Vec<u64> = input.files.iter().map(|f| f.size).collect();
    let open: OpenFile = Box::new(move |i| {
        if i == 3 {
            Ok(Box::new(io::repeat(0).take(sizes[i])) as Box<dyn Read + Send>)
        } else {
            Ok(Box::new(pattern(i, sizes[i])) as Box<dyn Read + Send>)
        }
    });
    (input, open)
}

#[test]
#[ignore]
fn largest_file_with_zero_source() {
    let (input, open) = largest_input();
    let (img, secs) = compose("max-file.img", 8 * GIB, 512, &input, open, false);
    eprintln!("4 GiB - 1 file streamed in {secs:.2}s ({:.2} GB/s)", img.layout.write_len as f64 / secs / 1e9);
    {
        let fs = mount(&img);
        let e = fs.root_dir().iter().map(|e| e.unwrap()).find(|e| e.file_name() == "sources").unwrap();
        let swm = e.to_dir().iter().map(|e| e.unwrap()).find(|e| e.file_name() == "install.swm").unwrap();
        assert_eq!(swm.len(), 4 * GIB - 1);
        let mut file = swm.to_file();
        file.seek(SeekFrom::Start(4 * GIB - 1 - 3 * MIB)).unwrap();
        let mut tail = Vec::new();
        file.read_to_end(&mut tail).unwrap();
        assert_eq!(tail.len() as u64, 3 * MIB);
        assert!(tail.iter().all(|&b| b == 0));
        assert_eq!(fs.stats().unwrap().free_clusters(), img.layout.clusters - img.layout.used_clusters);
    }
    check_fsck_fat(&img, Some("/SOURCES/INSTALL.SWM"));
    check_mdir(&img, &input);
}

#[test]
#[ignore]
fn two_tib_disk() {
    let input = small_input();
    let disk = 2048 * GIB + GIB;
    let (img, secs) = compose("d2t.img", disk, 512, &input, opener(&input), false);
    eprintln!("2 TiB: {:?}, streamed {} MiB in {secs:.2}s", img.layout, img.layout.write_len >> 20);
    assert_eq!(img.layout.fat_sectors as u64 * 512, 256 * MIB);
    check_raw_small(&img);
    let fs = mount(&img);
    assert_eq!(fs.stats().unwrap().free_clusters(), img.layout.clusters - img.layout.used_clusters);
    drop(fs);
    check_fatfs_tree(&img, &input);
    check_fsck_fat(&img, None);
    check_mdir_small(&img, &input);
}

fn check_raw_small(img: &Img) {
    let f = File::open(&img.path).unwrap();
    let mbr = read_at(&f, 0, 512);
    assert_eq!(le32(&mbr, 454) + le32(&mbr, 458), 1 << 32);
    assert!(read_at(&f, img.layout.disk_size - 512, 512).iter().all(|&b| b == 0));
}

fn check_mdir_small(img: &Img, input: &FatInput) {
    if !cfg!(target_os = "linux") || !have("mdir") {
        return;
    }
    let spec = format!("{}@@{}", img.path.display(), img.layout.partition_offset);
    let out = Command::new("mdir").env("LC_ALL", "C.UTF-8").args(["-/", "-b", "-i", &spec, "::"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    for f in &input.files {
        assert!(text.contains(&f.path), "{} missing in\n{text}", f.path);
    }
}

#[test]
#[ignore]
fn stream_throughput() {
    let input = FatInput {
        label: "SPEED".into(),
        files: (0..12)
            .map(|i| FatFile { path: format!("sources/install{i}.swm"), size: 512 * MIB + i * 4097 })
            .collect(),
        dirs: vec![],
        time: Some(fixed_time()),
    };
    let l = fat32::plan(&input, 64 * GIB, 512).unwrap();
    let sizes: Vec<u64> = input.files.iter().map(|f| f.size).collect();
    let open: OpenFile = Box::new(move |i| Ok(Box::new(io::repeat(0).take(sizes[i])) as Box<dyn Read + Send>));
    let t = Instant::now();
    let n = drain(&mut fat32::stream(&l, &input, open)).unwrap();
    let s = t.elapsed().as_secs_f64();
    assert_eq!(n, l.write_len);
    eprintln!("64 GiB disk, {} MiB stream in {s:.2}s: {:.2} GB/s", n >> 20, n as f64 / s / 1e9);
    let small = small_input();
    let l = fat32::plan(&small, 2048 * GIB, 512).unwrap();
    let t = Instant::now();
    let n = drain(&mut fat32::stream(&l, &small, opener(&small))).unwrap();
    let s = t.elapsed().as_secs_f64();
    eprintln!("2 TiB disk, {} MiB of metadata in {s:.2}s: {:.2} GB/s", n >> 20, n as f64 / s / 1e9);
}

#[cfg(target_os = "macos")]
struct Attached(String);

#[cfg(target_os = "macos")]
impl Drop for Attached {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil").args(["detach", &self.0]).output();
    }
}

#[cfg(target_os = "macos")]
fn mac_fsck_msdos(img: &Img) {
    let out = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-readonly", "-nomount", "-imagekey", "diskimage-class=CRawDiskImage"])
        .arg(&img.path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "hdiutil attach failed: {}", String::from_utf8_lossy(&out.stderr));
    let whole = text.split_whitespace().next().unwrap_or("").to_string();
    assert!(
        whole.len() > 9 && whole.starts_with("/dev/disk") && whole[9..].bytes().all(|b| b.is_ascii_digit()),
        "unexpected hdiutil output, the image may still be attached:\n{text}"
    );
    let _guard = Attached(whole.clone());
    let part = format!("{whole}s1");
    assert!(text.lines().any(|l| l.split_whitespace().next() == Some(part.as_str())), "{text}");
    let out = Command::new("/sbin/fsck_msdos").args(["-n", &part]).output().unwrap();
    let report = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    eprintln!("{text}{report}");
    assert!(out.status.success(), "fsck_msdos failed:\n{report}");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn macos_fsck_msdos() {
    let input = sample_input();
    let (img, _) = compose("mac-1g.img", GIB, 512, &input, opener(&input), false);
    mac_fsck_msdos(&img);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn macos_fsck_msdos_largest_file() {
    let (input, open) = largest_input();
    let (img, _) = compose("mac-max-file.img", 8 * GIB, 512, &input, open, false);
    mac_fsck_msdos(&img);
}
