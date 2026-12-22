use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::error::Error;
use crate::exfat;
use crate::fat32::{self, FatInput, FatOptions};
use crate::flash::{self, Destination, FlashOptions, Payload, Phase, Progress, Report};
use crate::job::{FileSystem, Layout, PartitionScheme, TargetSystem};
use crate::parttable;

const MIB: u64 = 1 << 20;

pub struct RegionStream {
    regions: Vec<(u64, Arc<Vec<u8>>)>,
    pos: u64,
    end: u64,
}

impl RegionStream {
    pub fn new(mut regions: Vec<(u64, Arc<Vec<u8>>)>) -> RegionStream {
        regions.sort_by_key(|r| r.0);
        let end = regions.iter().map(|(o, d)| o + d.len() as u64).max().unwrap_or(0);
        RegionStream { regions, pos: 0, end }
    }

    pub fn len(&self) -> u64 {
        self.end
    }

    pub fn is_empty(&self) -> bool {
        self.end == 0
    }
}

impl Read for RegionStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.end || buf.is_empty() {
            return Ok(0);
        }
        let n = ((self.end - self.pos) as usize).min(buf.len());
        let out = &mut buf[..n];
        out.fill(0);
        let (lo, hi) = (self.pos, self.pos + n as u64);
        for (off, data) in &self.regions {
            let (a, b) = (*off, off + data.len() as u64);
            if b <= lo || a >= hi {
                continue;
            }
            let s = a.max(lo);
            let e = b.min(hi);
            out[(s - lo) as usize..(e - lo) as usize].copy_from_slice(&data[(s - a) as usize..(e - a) as usize]);
        }
        self.pos += n as u64;
        Ok(n)
    }
}

pub fn exfat_clusters(disk_size: u64, block: u64, gpt: bool) -> (Vec<u32>, u32) {
    let end = partition_end(disk_size, block, gpt);
    let vol = end.saturating_sub(MIB);
    (exfat::valid_clusters(vol, block), exfat::default_cluster(vol))
}

fn partition_end(disk_size: u64, block: u64, gpt: bool) -> u64 {
    if gpt {
        let usable = (parttable::last_usable(disk_size, block) + 1) * block;
        if usable > 2 * MIB { usable / MIB * MIB } else { usable }
    } else {
        disk_size.min(1 << 41) / block * block
    }
}

pub(crate) struct Built {
    pub stream: RegionStream,
    pub extra: Vec<(u64, flash::Fill)>,
    pub tail: Option<(u64, u64)>,
}

pub(crate) fn build(layout: &Layout, disk_size: u64, block: u32) -> Result<Built, Error> {
    let gpt = layout.scheme == PartitionScheme::Gpt;
    let bs = block as u64;
    let seed = xxhash_rust::xxh3::xxh3_64(format!("{disk_size}{}{:?}", layout.label, std::time::SystemTime::now()).as_bytes());
    match layout.fs {
        FileSystem::Fat32 => {
            let input = FatInput { label: layout.label.clone(), files: vec![], dirs: vec![], time: None };
            let opts = FatOptions { gpt, bios_boot: false, cluster: layout.cluster };
            let l = fat32::plan_with(&input, disk_size, block, opts)?;
            crate::log!(
                "Empty FAT32 volume: {} bytes per cluster, {} clusters, label \"{}\", {}",
                l.cluster_size,
                l.clusters,
                l.label,
                if gpt { "GPT" } else { "MBR" }
            );
            let mut reader = fat32::stream(&l, &input, Box::new(|_| Err(io::Error::other("no files"))));
            let mut bytes = Vec::with_capacity(l.write_len as usize);
            reader.read_to_end(&mut bytes).map_err(|e| Error::io("Cannot build the FAT32 volume", e))?;
            Ok(Built { stream: RegionStream::new(vec![(0, Arc::new(bytes))]), extra: l.extra.clone(), tail: l.tail_wipe })
        }
        FileSystem::ExFat => {
            let end = partition_end(disk_size, bs, gpt);
            if end <= 2 * MIB {
                return Err(Error::Image("The drive is too small for exFAT.".into()));
            }
            let start = MIB;
            let size = end - start;
            let g = exfat::geometry(size, bs, layout.cluster)?;
            let label: String = layout.label.chars().take(11).collect();
            crate::log!(
                "Empty exFAT volume: {} bytes per cluster, {} clusters, label \"{}\", {}",
                g.cluster,
                g.clusters,
                label,
                if gpt { "GPT" } else { "MBR" }
            );
            let mut regions: Vec<(u64, Arc<Vec<u8>>)> = exfat::build(&g, start, &label, seed as u32)
                .into_iter()
                .map(|(o, d)| (o, Arc::new(d)))
                .collect();
            let mut extra = Vec::new();
            let mut tail_end = disk_size;
            if gpt {
                let name = if label.is_empty() { "Main Data Partition".to_string() } else { label.clone() };
                let t = parttable::gpt(
                    disk_size,
                    bs,
                    seed,
                    &[parttable::GptPart {
                        type_guid: parttable::BASIC_DATA,
                        first: start / bs,
                        last: end / bs - 1,
                        name: &name,
                        attributes: 0,
                    }],
                );
                tail_end = t.backup_offset;
                extra.push((t.backup_offset, flash::bytes(t.backup)));
                regions.push((0, Arc::new(t.head)));
            } else {
                regions.push((0, Arc::new(parttable::mbr(bs, seed as u32, None, &[(start / bs, size / bs, 0x07, false)]))));
            }
            let head_end = regions.iter().filter(|r| r.0 < start).map(|(o, d)| o + d.len() as u64).max().unwrap_or(0);
            regions.push((head_end, Arc::new(vec![0u8; (start - head_end) as usize])));
            let stream = RegionStream::new(regions);
            let wipe_start = (tail_end.saturating_sub(MIB) / bs * bs).max(stream.len().div_ceil(bs) * bs);
            let tail = (wipe_start < tail_end).then_some((wipe_start, tail_end - wipe_start));
            Ok(Built { stream, extra, tail })
        }
    }
}

pub fn format(
    layout: &Layout,
    dest: &Destination,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, Error> {
    let mut tracker = flash::Tracker::new(on_progress);
    tracker.phase(Phase::Preparing);
    if layout.target != TargetSystem::Uefi && layout.target != TargetSystem::BiosOrUefi {
        return Err(Error::Image("A non-bootable drive has no target system.".into()));
    }
    let (disk_size, block) = match dest {
        Destination::Device(a) => (a.drive().size, a.drive().block_size as u32),
        Destination::File(_) => match opts.file_size {
            Some(s) => (s, 512),
            None => return Err(Error::System("formatting a file needs a disk size".into())),
        },
    };
    let built = build(layout, disk_size, block)?;
    let len = built.stream.len();
    let name = format!("an empty {} volume", layout.fs.label());
    let opened = flash::open_target(dest, &[], &name, Some(len), Some(disk_size), opts, cancel, &mut tracker)?;
    let counter = crate::image::Counter::default();
    let payload = Payload {
        reader: Box::new(built.stream),
        consumed: &counter,
        source_total: len,
        image_total: Some(len),
        tail: built.tail,
        extra: built.extra,
    };
    flash::write_and_finish(opened, dest, payload, opts, cancel, &mut tracker)
}
