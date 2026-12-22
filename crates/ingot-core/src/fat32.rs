mod geometry;
mod names;
mod reader;
mod tree;

use std::io::{self, Read};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Error;
use geometry::{MIB, ROOT_CLUSTER};
use reader::{FatStream, Planned};
use tree::{Stamp, Tree};

pub const MAX_FILE_SIZE: u64 = u32::MAX as u64;
const TAIL_WIPE: u64 = MIB;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FatFile {
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FatInput {
    pub label: String,
    pub files: Vec<FatFile>,
    pub dirs: Vec<String>,
    pub time: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FatOptions {
    pub gpt: bool,
    pub bios_boot: bool,
    pub cluster: Option<u32>,
}

pub fn cluster_choices(disk_size: u64, block_size: u32, gpt: bool) -> (Vec<u32>, Option<u32>) {
    let list = geometry::valid_clusters(disk_size, block_size, gpt);
    let default = geometry::compute_with(disk_size, block_size, gpt, None).ok().map(|g| g.cluster_size);
    (list, default)
}

#[derive(Clone)]
pub struct FatLayout {
    pub disk_size: u64,
    pub block_size: u32,
    pub partition_offset: u64,
    pub partition_size: u64,
    pub sector_size: u32,
    pub cluster_size: u32,
    pub reserved_sectors: u32,
    pub fat_sectors: u32,
    pub data_offset: u64,
    pub clusters: u32,
    pub used_clusters: u32,
    pub volume_id: u32,
    pub disk_signature: u32,
    pub label: String,
    pub write_len: u64,
    pub tail_wipe: Option<(u64, u64)>,
    pub extra: Vec<(u64, crate::flash::Fill)>,
    pub gpt: bool,
    pub bios_boot: bool,
    plan: Arc<Planned>,
}

impl std::fmt::Debug for FatLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FatLayout")
            .field("disk_size", &self.disk_size)
            .field("block_size", &self.block_size)
            .field("partition_offset", &self.partition_offset)
            .field("partition_size", &self.partition_size)
            .field("sector_size", &self.sector_size)
            .field("cluster_size", &self.cluster_size)
            .field("reserved_sectors", &self.reserved_sectors)
            .field("fat_sectors", &self.fat_sectors)
            .field("data_offset", &self.data_offset)
            .field("clusters", &self.clusters)
            .field("used_clusters", &self.used_clusters)
            .field("volume_id", &format_args!("{:04X}-{:04X}", self.volume_id >> 16, self.volume_id & 0xffff))
            .field("disk_signature", &format_args!("{:08x}", self.disk_signature))
            .field("label", &self.label)
            .field("write_len", &self.write_len)
            .field("tail_wipe", &self.tail_wipe)
            .finish()
    }
}

pub type OpenFile = Box<dyn FnMut(usize) -> io::Result<Box<dyn Read + Send>> + Send>;

fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + (month <= 2) as i64;
    (year, month, day, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

#[cfg(unix)]
fn local_parts(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return civil(secs);
    }
    (
        tm.tm_year as i64 + 1900,
        tm.tm_mon as u32 + 1,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec.min(59) as u32,
    )
}

#[cfg(not(unix))]
fn local_parts(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    civil(secs)
}

fn dos_stamp(t: SystemTime) -> Stamp {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().min(i64::MAX as u64) as i64,
        Err(_) => 0,
    };
    let (y, mo, d, h, mi, s) = match local_parts(secs) {
        (y, ..) if y < 1980 => (1980, 1, 1, 0, 0, 0),
        (y, ..) if y > 2107 => (2107, 12, 31, 23, 59, 58),
        p => p,
    };
    Stamp {
        date: (((y - 1980) as u16) << 9) | ((mo as u16) << 5) | d as u16,
        time: ((h as u16) << 11) | ((mi as u16) << 5) | (s as u16 / 2),
    }
}

fn digest(input: &FatInput, stamp: Stamp, disk_size: u64) -> (u32, u32) {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&disk_size.to_le_bytes());
    bytes.extend_from_slice(&stamp.date.to_le_bytes());
    bytes.extend_from_slice(&stamp.time.to_le_bytes());
    if let Some(t) = input.time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        bytes.extend_from_slice(&t.as_nanos().to_le_bytes());
    }
    bytes.extend_from_slice(input.label.as_bytes());
    for f in &input.files {
        bytes.push(0);
        bytes.extend_from_slice(f.path.as_bytes());
        bytes.extend_from_slice(&f.size.to_le_bytes());
    }
    for d in &input.dirs {
        bytes.push(1);
        bytes.extend_from_slice(d.as_bytes());
    }
    let h = xxhash_rust::xxh3::xxh3_128(&bytes);
    let a = (h as u32).max(1);
    let b = ((h >> 64) as u32).max(1);
    (a, b)
}

pub fn plan(input: &FatInput, disk_size: u64, block_size: u32) -> Result<FatLayout, Error> {
    plan_with(input, disk_size, block_size, FatOptions::default())
}

pub fn plan_with(input: &FatInput, disk_size: u64, block_size: u32, opts: FatOptions) -> Result<FatLayout, Error> {
    if opts.bios_boot && (block_size != 512 || opts.gpt) {
        return Err(Error::Image(
            "BIOS boot code needs an MBR partition table and a drive with 512-byte sectors; choose UEFI for this drive.".into(),
        ));
    }
    for f in &input.files {
        if f.size > MAX_FILE_SIZE {
            return Err(Error::Image(format!(
                "\"{}\" is {} bytes; FAT32 cannot hold files of 4 GiB or more (the largest allowed size is {MAX_FILE_SIZE} bytes).",
                f.path, f.size
            )));
        }
    }
    let geo = geometry::compute_with(disk_size, block_size, opts.gpt, opts.cluster)?;
    let tree = Tree::build(&input.dirs, &input.files)?;
    let stamp = dos_stamp(input.time.unwrap_or_else(SystemTime::now));
    let label = names::volume_label(&input.label);
    let sizes: Vec<u64> = input.files.iter().map(|f| f.size).collect();
    let placed = tree.place(&sizes, geo.cluster_size, label.as_ref(), stamp)?;
    let used = placed.next_free as u64 - ROOT_CLUSTER as u64;
    let cs = geo.cluster_size as u64;
    let partition_end = geo.partition_offset + geo.partition_size;
    if used > geo.clusters as u64 {
        return Err(Error::TooLarge { image: geo.data_offset + used * cs, capacity: partition_end });
    }
    let free = geo.clusters - used as u32;
    let next_free = if free > 0 { placed.next_free } else { u32::MAX };
    let (volume_id, disk_signature) = digest(input, stamp, disk_size);
    let label_bytes = label.unwrap_or(*b"NO NAME    ");
    let label_text = label.map(|l| String::from_utf8_lossy(&l).trim_end().to_string()).unwrap_or_default();
    let mut extra = Vec::new();
    let mut tail_end = disk_size;
    let mbr = if opts.gpt {
        let name = if label_text.is_empty() { "Main Data Partition".to_string() } else { label_text.clone() };
        let g = geometry::gpt(&geo, disk_size, (volume_id as u64) << 32 | disk_signature as u64, &name);
        tail_end = g.backup_offset;
        extra.push((g.backup_offset, crate::flash::bytes(g.backup)));
        g.head
    } else {
        geometry::mbr(&geo, disk_signature, opts.bios_boot)
    };
    let mut boot = geometry::boot_sector(&geo, volume_id, &label_bytes);
    if opts.bios_boot {
        geometry::add_bios_code(&mut boot);
    }
    let info = geometry::fs_info(&geo, free, next_free);
    let reserved = geometry::reserved_region(&geo, &boot, &info, opts.bios_boot);
    let segments = Planned::segments(&geo, mbr.len() as u64, placed.dir_bytes.len() as u64, &placed.files);
    let write_len = segments.last().map(|s| s.start + s.len).unwrap_or(0);
    let bs = geo.block_size as u64;
    let wipe_start = (tail_end.saturating_sub(TAIL_WIPE) / bs * bs).max(write_len.div_ceil(bs) * bs);
    let tail_wipe = (wipe_start < tail_end).then_some((wipe_start, tail_end - wipe_start));
    let plan = Planned {
        mbr,
        reserved,
        dirs: placed.dir_bytes,
        ends: placed.ends,
        next_free: placed.next_free,
        files: placed.files,
        paths: input.files.iter().map(|f| f.path.clone()).collect(),
        sizes,
        segments,
    };
    Ok(FatLayout {
        disk_size,
        block_size,
        partition_offset: geo.partition_offset,
        partition_size: geo.partition_size,
        sector_size: geo.sector_size,
        cluster_size: geo.cluster_size,
        reserved_sectors: geo.reserved_sectors,
        fat_sectors: geo.fat_sectors,
        data_offset: geo.data_offset,
        clusters: geo.clusters,
        used_clusters: used as u32,
        volume_id,
        disk_signature,
        label: label_text,
        write_len,
        tail_wipe,
        extra,
        gpt: opts.gpt,
        bios_boot: opts.bios_boot,
        plan: Arc::new(plan),
    })
}

pub fn stream(layout: &FatLayout, input: &FatInput, open: OpenFile) -> Box<dyn Read + Send> {
    let plan = Arc::clone(&layout.plan);
    let same = plan.paths.len() == input.files.len()
        && input.files.iter().enumerate().all(|(i, f)| plan.paths[i] == f.path && plan.sizes[i] == f.size);
    if !same {
        return Box::new(FatStream::failing(
            plan,
            open,
            io::ErrorKind::InvalidInput,
            "the file list differs from the one the FAT32 layout was planned for".into(),
        ));
    }
    Box::new(FatStream { plan, open, pos: 0, seg: 0, src: None, failed: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(civil(1_798_000_000), (2026, 12, 23, 4, 26, 40));
    }
}
