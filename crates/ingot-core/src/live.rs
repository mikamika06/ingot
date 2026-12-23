use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use crate::error::Error;
use crate::ext4;
use crate::flash::{self, Destination, Fill, FlashOptions, Payload, PatchReader, Phase, Progress, Report};
use crate::image::{self, ImageInfo};
use crate::iso::{self, IsoTree};
use crate::parttable;

const MIB: u64 = 1 << 20;
pub const MIN_PERSISTENCE: u64 = 256 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveFlavor {
    Casper,
    DebianLive,
}

#[derive(Clone, Debug)]
pub struct LiveIso {
    pub flavor: LiveFlavor,
    pub name: String,
    pub image_size: u64,
    configs: Vec<(String, u64, u64)>,
}

impl LiveIso {
    pub fn label(&self) -> &'static str {
        match self.flavor {
            LiveFlavor::Casper => "writable",
            LiveFlavor::DebianLive => "persistence",
        }
    }

    pub fn kernel_flag(&self) -> &'static str {
        match self.flavor {
            LiveFlavor::Casper => "persistent",
            LiveFlavor::DebianLive => "persistence",
        }
    }

    pub fn persistence_start(&self) -> u64 {
        self.image_size.div_ceil(MIB) * MIB
    }

    pub fn max_persistence(&self, drive_size: u64) -> u64 {
        let usable = drive_size.saturating_sub(parttable::ENTRIES_BYTES + 4096 + MIB);
        let free = usable.saturating_sub(self.persistence_start()) / MIB * MIB;
        if free < MIN_PERSISTENCE { 0 } else { free }
    }
}

fn read_file(f: &File, tree: &IsoTree, path: &str) -> Option<Vec<u8>> {
    let entry = tree.find(path)?;
    if entry.size > 1 << 20 {
        return None;
    }
    let len = f.metadata().ok()?.len();
    let img = iso::Image { file: f, len };
    img.read_extents(&entry.extents, entry.size, "ISO 9660", path).ok()
}

fn short_name(info: &str) -> String {
    let cut = [" \"", " - ", " ("].iter().filter_map(|m| info.find(m)).min().unwrap_or(info.len());
    info[..cut].trim().to_string()
}

pub fn inspect(path: &Path) -> Result<Option<LiveIso>, Error> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let tree = match iso::read_tree(&f) {
        Ok(t) => t,
        Err(_) => return Ok(None),
    };
    if tree.kind == iso::FsKind::Udf {
        return Ok(None);
    }
    let image_size = f.metadata().map_err(|e| Error::io("Cannot read the image size", e))?.len();
    let has_casper = tree.has_dir("casper") && tree.files.iter().any(|x| x.path.to_ascii_lowercase().starts_with("casper/") && x.path.ends_with(".squashfs"));
    let has_live = tree.has_dir("live") && tree.find("live/filesystem.squashfs").is_some();
    let flavor = if has_casper {
        LiveFlavor::Casper
    } else if has_live {
        LiveFlavor::DebianLive
    } else {
        return Ok(None);
    };
    let mut configs = Vec::new();
    for cfg in ["boot/grub/grub.cfg", "isolinux/live.cfg", "isolinux/menu.cfg", "boot/grub/loopback.cfg"] {
        if let Some(entry) = tree.find(cfg) {
            if entry.extents.len() == 1 {
                configs.push((cfg.to_string(), entry.extents[0].offset, entry.size));
            }
        }
    }
    if configs.is_empty() {
        return Ok(None);
    }
    let name = read_file(&f, &tree, ".disk/info")
        .map(|b| short_name(String::from_utf8_lossy(&b).lines().next().unwrap_or("")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tree.label.clone());
    Ok(Some(LiveIso { flavor, name, image_size, configs }))
}

fn add_flag(text: &str, flavor: LiveFlavor, flag: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        let kernel_line = match flavor {
            LiveFlavor::Casper => (t.starts_with("linux") || t.starts_with("append") || t.starts_with("APPEND")) && line.contains("vmlinuz") || line.contains("boot=casper"),
            LiveFlavor::DebianLive => (t.starts_with("linux") || t.starts_with("append") || t.starts_with("APPEND")) && line.contains("boot=live"),
        };
        if !kernel_line || line.split_whitespace().any(|w| w == flag) {
            out.push_str(line);
            continue;
        }
        let anchor = match flavor {
            LiveFlavor::Casper => line.find("vmlinuz").map(|i| i + "vmlinuz".len()).or_else(|| line.find("boot=casper").map(|i| i + "boot=casper".len())),
            LiveFlavor::DebianLive => line.find("boot=live").map(|i| i + "boot=live".len()),
        };
        match anchor {
            Some(i) => {
                out.push_str(&line[..i]);
                out.push(' ');
                out.push_str(flag);
                out.push_str(&line[i..]);
            }
            None => out.push_str(line),
        }
    }
    out
}

fn find_dir_records(f: &File, extent_lba: u32, size: u32, limit: u64) -> Vec<u64> {
    let mut pattern = Vec::with_capacity(16);
    pattern.extend_from_slice(&extent_lba.to_le_bytes());
    pattern.extend_from_slice(&extent_lba.to_be_bytes());
    pattern.extend_from_slice(&size.to_le_bytes());
    pattern.extend_from_slice(&size.to_be_bytes());
    let mut hits = Vec::new();
    let chunk = 4 * MIB as usize;
    let mut buf = vec![0u8; chunk + 16];
    let mut off = 16 * 2048u64;
    while off < limit {
        let n = match f.read_at(&mut buf, off) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let hay = &buf[..n];
        let mut i = 0;
        while i + 16 <= hay.len() {
            if hay[i..i + 16] == pattern[..] && i >= 2 {
                hits.push(off + i as u64 - 2);
            }
            i += 1;
        }
        off += chunk as u64;
    }
    hits.sort();
    hits.dedup();
    hits
}

struct Plan {
    patches: Vec<(u64, Vec<u8>)>,
    extra: Vec<(u64, Fill)>,
    needed: u64,
}

fn read_at(f: &File, off: u64, len: usize) -> Result<Vec<u8>, Error> {
    let mut b = vec![0u8; len];
    f.read_exact_at(&mut b, off).map_err(|e| Error::io("Cannot read the image", e))?;
    Ok(b)
}

fn plan(live: &LiveIso, iso_path: &Path, disk_size: u64, persistence: u64, block: u64) -> Result<Plan, Error> {
    if block != 512 {
        return Err(Error::Image("Persistence needs a drive with 512-byte sectors.".into()));
    }
    let f = File::open(iso_path).map_err(|e| Error::io("Cannot open the image", e))?;
    let start = live.persistence_start();
    let max = live.max_persistence(disk_size);
    if persistence < MIN_PERSISTENCE || persistence > max {
        return Err(Error::Image(format!(
            "The persistence size must be between {} and {} on this drive.",
            crate::human_bytes(MIN_PERSISTENCE),
            crate::human_bytes(max)
        )));
    }
    let size = persistence / MIB * MIB;
    let first = start / block;
    let last = (start + size) / block - 1;
    let mut patches = Vec::new();
    let mut extra = Vec::new();

    let mbr = read_at(&f, 0, 512)?;
    let hdr = read_at(&f, 512, 512)?;
    let n = disk_size / block;
    let uuid = parttable::random_guid(xxhash_rust::xxh3::xxh3_64(format!("{}{disk_size}{size}", live.name).as_bytes()) ^ now_secs());
    if &hdr[0..8] == b"EFI PART" {
        let entries_lba = u64::from_le_bytes(hdr[72..80].try_into().expect("8"));
        let count = u32::from_le_bytes(hdr[80..84].try_into().expect("4")) as usize;
        let esize = u32::from_le_bytes(hdr[84..88].try_into().expect("4")) as usize;
        let first_usable = u64::from_le_bytes(hdr[40..48].try_into().expect("8"));
        if esize != 128 || count == 0 || entries_lba != 2 || 2 + (count as u64).div_ceil(4) > first_usable.max(34) {
            return Err(Error::Image("This image's GPT is laid out in a way Ingot does not change; persistence is not available.".into()));
        }
        if count > 128 {
            let tail = read_at(&f, 1024 + 128 * 128, (count - 128) * 128)?;
            if tail.iter().any(|b| *b != 0) {
                return Err(Error::Image("This image's GPT uses more than 128 entries; persistence is not available.".into()));
            }
        }
        let mut entries = read_at(&f, 1024, 128 * 128)?;
        entries[count.min(128) * 128..].fill(0);
        let slot = (0..128).find(|i| entries[i * 128..i * 128 + 16].iter().all(|b| *b == 0)).ok_or_else(|| Error::Image("The image's GPT has no free entry.".into()))?;
        for i in 0..128 {
            let e = &entries[i * 128..i * 128 + 128];
            if e[..16].iter().all(|b| *b == 0) {
                continue;
            }
            let l = u64::from_le_bytes(e[40..48].try_into().expect("8"));
            if l >= first {
                return Err(Error::Image("The image's partitions overlap the space for persistence.".into()));
            }
        }
        let e = &mut entries[slot * 128..slot * 128 + 128];
        e[0..16].copy_from_slice(&parttable::guid_bytes(parttable::LINUX_DATA));
        e[16..32].copy_from_slice(&uuid);
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
        for (j, u) in live.label().encode_utf16().enumerate() {
            e[56 + j * 2..58 + j * 2].copy_from_slice(&u.to_le_bytes());
        }
        let entries_crc = crc32fast::hash(&entries);
        let last_usable = parttable::last_usable(disk_size, block);
        let make = |mine: u64, alt: u64, elba: u64| {
            let mut h = hdr.clone();
            h[16..20].fill(0);
            h[24..32].copy_from_slice(&mine.to_le_bytes());
            h[32..40].copy_from_slice(&alt.to_le_bytes());
            h[48..56].copy_from_slice(&last_usable.to_le_bytes());
            h[72..80].copy_from_slice(&elba.to_le_bytes());
            h[80..84].copy_from_slice(&128u32.to_le_bytes());
            h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
            h[92..].fill(0);
            let crc = crc32fast::hash(&h[..92]);
            h[16..20].copy_from_slice(&crc.to_le_bytes());
            h
        };
        let mut new_mbr = mbr.clone();
        for i in 0..4 {
            let o = 446 + i * 16;
            if new_mbr[o + 4] == 0xee {
                new_mbr[o + 12..o + 16].copy_from_slice(&((n - 1).min(u32::MAX as u64) as u32).to_le_bytes());
            }
        }
        let mut head = new_mbr;
        head.extend_from_slice(&make(1, n - 1, 2));
        head.extend_from_slice(&entries);
        patches.push((0, head));
        let backup_lba = n - 1 - 32;
        let mut backup = entries.clone();
        backup.extend_from_slice(&make(n - 1, 1, backup_lba));
        extra.push((backup_lba * block, flash::bytes(backup)));
        crate::log!("GPT: added partition {} \"{}\" at sectors {first} to {last}", slot + 1, live.label());
    } else if mbr[510] == 0x55 && mbr[511] == 0xaa {
        let slot = (0..4).find(|i| mbr[446 + i * 16 + 4] == 0).ok_or_else(|| Error::Image("The image's MBR has no free partition slot.".into()))?;
        let mut new_mbr = mbr.clone();
        parttable::mbr_entry(&mut new_mbr, slot, first, last - first + 1, 0x83, false);
        patches.push((0, new_mbr));
        crate::log!("MBR: added partition {} (Linux) at sectors {first} to {last}", slot + 1);
    } else {
        return Err(Error::Image("The image has no partition table; persistence is not available.".into()));
    }

    for (path, offset, size) in &live.configs {
        let old = read_at(&f, *offset, *size as usize)?;
        let text = String::from_utf8_lossy(&old).into_owned();
        let new = add_flag(&text, live.flavor, live.kernel_flag());
        if new == text {
            continue;
        }
        let room = size.div_ceil(2048) * 2048;
        if new.len() as u64 > room {
            return Err(Error::Image(format!("{path} has no room for the persistence option.")));
        }
        let lba = (offset / 2048) as u32;
        let records = find_dir_records(&f, lba, *size as u32, (*offset).min(128 * MIB));
        if records.is_empty() {
            return Err(Error::Image(format!("The directory entry of {path} was not found.")));
        }
        let mut data = new.clone().into_bytes();
        data.resize(room as usize, 0);
        patches.push((*offset, data));
        let nl = new.len() as u32;
        for r in &records {
            let mut both = Vec::with_capacity(8);
            both.extend_from_slice(&nl.to_le_bytes());
            both.extend_from_slice(&nl.to_be_bytes());
            patches.push((r + 10, both));
        }
        crate::log!("{path}: added \"{}\" to the kernel lines ({} directory records updated)", live.kernel_flag(), records.len());
    }

    let mut files = Vec::new();
    let conf = b"/ union\n".to_vec();
    if live.flavor == LiveFlavor::DebianLive {
        files.push(ext4::FileSpec { name: "persistence.conf", data: &conf });
    }
    let regions = ext4::build(size, live.label(), uuid, now_secs() as u32, &files)?;
    let mut zeroed = 0u64;
    for r in regions {
        match r {
            ext4::Region::Bytes(o, d) => extra.push((start + o, flash::bytes(d))),
            ext4::Region::Zero(o, len) => {
                zeroed += len;
                extra.push((start + o, Fill::Zero(len)));
            }
        }
    }
    extra.sort_by_key(|e| e.0);
    crate::log!(
        "Persistence: {} ext4 volume \"{}\" at {} MiB ({} of inode tables zeroed)",
        crate::human_bytes(size),
        live.label(),
        start >> 20,
        crate::human_bytes(zeroed)
    );
    Ok(Plan { patches, extra, needed: disk_size })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn flash_live(
    info: &ImageInfo,
    live: &LiveIso,
    persistence: u64,
    dest: &Destination,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, Error> {
    let mut tracker = flash::Tracker::new(on_progress);
    tracker.phase(Phase::Preparing);
    let (disk_size, block) = match dest {
        Destination::Device(a) => (a.drive().size, a.drive().block_size),
        Destination::File(_) => match opts.file_size {
            Some(s) => (s, 512),
            None => return Err(Error::System("writing persistence to a file needs a disk size".into())),
        },
    };
    crate::log!("{} ({:?}) with {} of persistence", live.name, live.flavor, crate::human_bytes(persistence));
    let p = plan(live, &info.path, disk_size, persistence, block)?;
    let name = info.display_name();
    let opened = flash::open_target(dest, &[&info.path], &name, Some(p.needed.min(disk_size)), Some(disk_size), opts, cancel, &mut tracker)?;
    let source = image::open(info)?;
    let payload = Payload {
        reader: Box::new(PatchReader::new(source.reader, p.patches)),
        consumed: &source.consumed,
        source_total: info.source_total(),
        image_total: info.image_size,
        tail: None,
        extra: p.extra,
    };
    flash::write_and_finish(opened, dest, payload, opts, cancel, &mut tracker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_flag_to_casper_kernel_lines() {
        let cfg = "menuentry \"Try\" {\n\tlinux\t/casper/vmlinuz  --- quiet splash\n\tinitrd\t/casper/initrd\n}\n";
        let out = add_flag(cfg, LiveFlavor::Casper, "persistent");
        assert!(out.contains("\tlinux\t/casper/vmlinuz persistent  --- quiet splash\n"));
        assert_eq!(add_flag(&out, LiveFlavor::Casper, "persistent"), out);
        let deb = "linux /live/vmlinuz boot=live components quiet splash\n";
        assert_eq!(add_flag(deb, LiveFlavor::DebianLive, "persistence"), "linux /live/vmlinuz boot=live persistence components quiet splash\n");
    }

    fn xorriso_like_image(count: u32, tag: &str) -> (tempfile_path::Guard, u64) {
        let sectors = 4096u64;
        let mut img = vec![0u8; (sectors * 512) as usize];
        img[446 + 4] = 0xee;
        img[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
        img[446 + 12..446 + 16].copy_from_slice(&((sectors - 1) as u32).to_le_bytes());
        img[510] = 0x55;
        img[511] = 0xaa;
        let h = &mut img[512..1024];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&1u64.to_le_bytes());
        h[32..40].copy_from_slice(&(sectors - 1).to_le_bytes());
        h[40..48].copy_from_slice(&64u64.to_le_bytes());
        h[48..56].copy_from_slice(&(sectors - 64).to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&count.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        let e = &mut img[1024..1152];
        e[0..16].copy_from_slice(&parttable::guid_bytes(parttable::LINUX_DATA));
        e[16] = 1;
        e[32..40].copy_from_slice(&64u64.to_le_bytes());
        e[40..48].copy_from_slice(&(sectors - 100).to_le_bytes());
        let path = std::env::temp_dir().join(format!("ingot-live-gpt-{tag}-{count}-{}.img", std::process::id()));
        std::fs::write(&path, &img).expect("write image");
        (tempfile_path::Guard(path), sectors * 512)
    }

    mod tempfile_path {
        pub struct Guard(pub std::path::PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }

    #[test]
    fn short_names_from_disk_info() {
        assert_eq!(short_name("Ubuntu 26.10 \"Stonking Stingray\" - Official amd64 (20261013)"), "Ubuntu 26.10");
        assert_eq!(short_name("Debian GNU/Linux 13.2.0 \"Trixie\" - Official amd64 NETINST with firmware 20251115-10:23"), "Debian GNU/Linux 13.2.0");
        assert_eq!(short_name("Linux Mint 22.2 \"Zara\" - Release amd64 20250817"), "Linux Mint 22.2");
        assert_eq!(short_name("  Plain Name  "), "Plain Name");
    }

    #[test]
    fn persistence_accepts_xorriso_gpt_with_248_entries() {
        for count in [128u32, 248] {
            let (img, size) = xorriso_like_image(count, "ok");
            let live = LiveIso { flavor: LiveFlavor::Casper, name: "Test".into(), image_size: size, configs: Vec::new() };
            let plan = plan(&live, &img.0, 4 << 30, 512 * MIB, 512).expect("plan");
            let head = &plan.patches[0].1;
            assert_eq!(&head[512..520], b"EFI PART");
            assert_eq!(u32::from_le_bytes(head[512 + 80..512 + 84].try_into().unwrap()), 128);
            let second = &head[1024 + 128..1024 + 256];
            assert_eq!(&second[0..16], &parttable::guid_bytes(parttable::LINUX_DATA));
        }
    }

    #[test]
    fn persistence_refuses_gpt_with_used_entries_past_128() {
        let (img, size) = xorriso_like_image(248, "bad");
        let mut bytes = std::fs::read(&img.0).expect("read");
        bytes[1024 + 200 * 128] = 7;
        std::fs::write(&img.0, &bytes).expect("write");
        let live = LiveIso { flavor: LiveFlavor::Casper, name: "Test".into(), image_size: size, configs: Vec::new() };
        assert!(plan(&live, &img.0, 4 << 30, 512 * MIB, 512).is_err());
    }
}
