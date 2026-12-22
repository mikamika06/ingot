use crate::Error;

pub(super) const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
pub(super) const PARTITION_OFFSET: u64 = MIB;
pub(super) const MBR_LIMIT: u64 = 1 << 41;
pub(super) const MIN_CLUSTERS: u64 = 65_525;
pub(super) const MAX_CLUSTERS: u64 = 0x0fff_fff5;
pub(super) const MIN_RESERVED: u64 = 32;
const MAX_CLUSTER_BYTES: u64 = 64 * 1024;
pub(super) const FS_INFO_SECTOR: usize = 1;
pub(super) const BACKUP_BOOT_SECTOR: usize = 6;
pub(super) const ROOT_CLUSTER: u32 = 2;

#[derive(Clone, Debug)]
pub(super) struct Geometry {
    pub block_size: u32,
    pub sector_size: u32,
    pub partition_offset: u64,
    pub partition_size: u64,
    pub cluster_size: u32,
    pub reserved_sectors: u32,
    pub fat_sectors: u32,
    pub data_offset: u64,
    pub clusters: u32,
}

impl Geometry {
    pub fn total_sectors(&self) -> u32 {
        (self.partition_size / self.sector_size as u64) as u32
    }

    pub fn fat_offset(&self, n: u64) -> u64 {
        self.partition_offset + (self.reserved_sectors as u64 + n * self.fat_sectors as u64) * self.sector_size as u64
    }

    pub fn fat_bytes(&self) -> u64 {
        self.fat_sectors as u64 * self.sector_size as u64
    }

    pub fn cluster_offset(&self, cluster: u32) -> u64 {
        self.data_offset + (cluster as u64 - 2) * self.cluster_size as u64
    }
}

fn default_cluster(partition: u64) -> u64 {
    match partition {
        p if p <= 64 * MIB => 512,
        p if p <= 128 * MIB => 1024,
        p if p <= 256 * MIB => 2048,
        p if p <= 8 * GIB => 4096,
        p if p <= 16 * GIB => 8192,
        p if p <= 32 * GIB => 16384,
        _ => 32768,
    }
}

struct Fit {
    reserved: u64,
    fat: u64,
    data_offset: u64,
    clusters: u64,
}

fn fit(offset: u64, sectors: u64, ss: u64, cs: u64) -> Option<Fit> {
    let spc = cs / ss;
    let mut fat = 0u64;
    loop {
        let meta_end = offset + (MIN_RESERVED + 2 * fat) * ss;
        let data_offset = meta_end.div_ceil(cs) * cs;
        let meta = (data_offset - offset) / ss;
        if meta >= sectors {
            return None;
        }
        let clusters = (sectors - meta) / spc;
        let need = ((clusters + 2) * 4).div_ceil(ss);
        if need <= fat {
            return Some(Fit { reserved: meta - 2 * fat, fat, data_offset, clusters });
        }
        fat = need;
    }
}

fn too_small(disk_size: u64, ss: u64, clusters: u64) -> Error {
    Error::Image(format!(
        "The drive ({}) is too small for a FAT32 volume: with {ss}-byte sectors it holds only {clusters} clusters, and FAT32 needs at least {MIN_CLUSTERS}.",
        crate::human_bytes(disk_size)
    ))
}

pub(super) const GPT_ENTRIES_BYTES: u64 = 128 * 128;

pub(super) fn gpt_reserved_tail(ss: u64) -> u64 {
    GPT_ENTRIES_BYTES + ss
}

pub(super) fn partition_end(disk_size: u64, ss: u64, gpt: bool) -> u64 {
    if gpt {
        let usable = disk_size.saturating_sub(gpt_reserved_tail(ss)) / ss * ss;
        if usable > PARTITION_OFFSET + MIB { usable / MIB * MIB } else { usable }
    } else {
        disk_size.min(MBR_LIMIT) / ss * ss
    }
}

pub(super) fn valid_clusters(disk_size: u64, block_size: u32, gpt: bool) -> Vec<u32> {
    let ss = block_size as u64;
    let end = partition_end(disk_size, ss, gpt);
    if end <= PARTITION_OFFSET {
        return Vec::new();
    }
    let sectors = (end - PARTITION_OFFSET) / ss;
    let mut out = Vec::new();
    let mut cs = ss;
    while cs <= MAX_CLUSTER_BYTES {
        if let Some(f) = fit(PARTITION_OFFSET, sectors, ss, cs) {
            if (MIN_CLUSTERS..=MAX_CLUSTERS).contains(&f.clusters) {
                out.push(cs as u32);
            }
        }
        cs *= 2;
    }
    out
}

#[cfg(test)]
pub(super) fn compute(disk_size: u64, block_size: u32) -> Result<Geometry, Error> {
    compute_with(disk_size, block_size, false, None)
}

pub(super) fn compute_with(disk_size: u64, block_size: u32, gpt: bool, cluster: Option<u32>) -> Result<Geometry, Error> {
    if block_size != 512 && block_size != 4096 {
        return Err(Error::Image(format!(
            "The drive reports {block_size}-byte blocks; the FAT32 writer supports only 512- and 4096-byte blocks."
        )));
    }
    let ss = block_size as u64;
    if disk_size == 0 || !disk_size.is_multiple_of(ss) {
        return Err(Error::Image(format!(
            "The drive size ({disk_size} bytes) is not a whole number of {block_size}-byte blocks."
        )));
    }
    let end = partition_end(disk_size, ss, gpt);
    if end <= PARTITION_OFFSET {
        return Err(too_small(disk_size, ss, 0));
    }
    let partition_size = end - PARTITION_OFFSET;
    let sectors = partition_size / ss;
    let mut cs;
    let mut got;
    if let Some(want) = cluster {
        let want = want as u64;
        if !want.is_power_of_two() || want < ss || want > MAX_CLUSTER_BYTES {
            return Err(Error::Image(format!(
                "A FAT32 cluster must be a power of two from {ss} bytes to 64 KB; {want} bytes is not allowed."
            )));
        }
        cs = want;
        got = fit(PARTITION_OFFSET, sectors, ss, cs);
        if got.as_ref().is_none_or(|f| !(MIN_CLUSTERS..=MAX_CLUSTERS).contains(&f.clusters)) {
            return Err(Error::Image(format!(
                "{} clusters do not fit FAT32's limits on a {} drive; choose another cluster size.",
                crate::human_bytes(want),
                crate::human_bytes(disk_size)
            )));
        }
    } else {
        cs = default_cluster(partition_size).max(ss);
        got = fit(PARTITION_OFFSET, sectors, ss, cs);
        while cs > ss && got.as_ref().is_none_or(|f| f.clusters < MIN_CLUSTERS) {
            cs /= 2;
            got = fit(PARTITION_OFFSET, sectors, ss, cs);
        }
        while cs < MAX_CLUSTER_BYTES && got.as_ref().is_some_and(|f| f.clusters > MAX_CLUSTERS) {
            cs *= 2;
            got = fit(PARTITION_OFFSET, sectors, ss, cs);
        }
    }
    let f = match got {
        Some(f) if f.clusters < MIN_CLUSTERS => return Err(too_small(disk_size, ss, f.clusters)),
        None => return Err(too_small(disk_size, ss, 0)),
        Some(f) if f.clusters > MAX_CLUSTERS => {
            return Err(Error::Image(format!(
                "The drive ({}) needs more clusters than FAT32 allows.",
                crate::human_bytes(disk_size)
            )));
        }
        Some(f) => f,
    };
    Ok(Geometry {
        block_size,
        sector_size: block_size,
        partition_offset: PARTITION_OFFSET,
        partition_size,
        cluster_size: cs as u32,
        reserved_sectors: f.reserved as u32,
        fat_sectors: f.fat as u32,
        data_offset: f.data_offset,
        clusters: f.clusters as u32,
    })
}

fn chs(lba: u64) -> [u8; 3] {
    crate::parttable::chs(lba)
}

pub(super) const MBR_CODE: &[u8; 440] = include_bytes!("../../boot/mbr.bin");
pub(super) const VBR_CODE: &[u8; 1536] = include_bytes!("../../boot/fat32.bin");
pub(super) const STAGE2_SECTOR: usize = 2;

pub(super) fn mbr(g: &Geometry, signature: u32, bios: bool) -> Vec<u8> {
    let mut m = vec![0u8; 512];
    if bios {
        m[..440].copy_from_slice(MBR_CODE);
    } else {
        m[..5].copy_from_slice(&[0xcd, 0x18, 0xf4, 0xeb, 0xfd]);
    }
    m[440..444].copy_from_slice(&signature.to_le_bytes());
    let bs = g.block_size as u64;
    let start = g.partition_offset / bs;
    let count = g.partition_size / bs;
    let p = &mut m[446..462];
    p[0] = 0x80;
    p[1..4].copy_from_slice(&chs(start));
    p[4] = 0x0c;
    p[5..8].copy_from_slice(&chs(start + count - 1));
    p[8..12].copy_from_slice(&(start as u32).to_le_bytes());
    p[12..16].copy_from_slice(&(count as u32).to_le_bytes());
    m[510] = 0x55;
    m[511] = 0xaa;
    m
}

pub(super) fn gpt(g: &Geometry, disk_size: u64, seed: u64, name: &str) -> crate::parttable::Gpt {
    let ss = g.block_size as u64;
    let start = g.partition_offset / ss;
    let last = start + g.partition_size / ss - 1;
    crate::parttable::gpt(
        disk_size,
        ss,
        seed,
        &[crate::parttable::GptPart { type_guid: crate::parttable::BASIC_DATA, first: start, last, name, attributes: 0 }],
    )
}

pub(super) fn boot_sector(g: &Geometry, volume_id: u32, label: &[u8; 11]) -> Vec<u8> {
    let ss = g.sector_size as usize;
    let mut b = vec![0u8; ss];
    b[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    b[3..11].copy_from_slice(b"MSWIN4.1");
    b[11..13].copy_from_slice(&(g.sector_size as u16).to_le_bytes());
    b[13] = (g.cluster_size / g.sector_size) as u8;
    b[14..16].copy_from_slice(&(g.reserved_sectors as u16).to_le_bytes());
    b[16] = 2;
    b[21] = 0xf8;
    b[24..26].copy_from_slice(&63u16.to_le_bytes());
    b[26..28].copy_from_slice(&255u16.to_le_bytes());
    b[28..32].copy_from_slice(&((g.partition_offset / g.sector_size as u64) as u32).to_le_bytes());
    b[32..36].copy_from_slice(&g.total_sectors().to_le_bytes());
    b[36..40].copy_from_slice(&g.fat_sectors.to_le_bytes());
    b[44..48].copy_from_slice(&ROOT_CLUSTER.to_le_bytes());
    b[48..50].copy_from_slice(&(FS_INFO_SECTOR as u16).to_le_bytes());
    b[50..52].copy_from_slice(&(BACKUP_BOOT_SECTOR as u16).to_le_bytes());
    b[64] = 0x80;
    b[66] = 0x29;
    b[67..71].copy_from_slice(&volume_id.to_le_bytes());
    b[71..82].copy_from_slice(label);
    b[82..90].copy_from_slice(b"FAT32   ");
    b[90..95].copy_from_slice(&[0xcd, 0x18, 0xf4, 0xeb, 0xfd]);
    b[510] = 0x55;
    b[511] = 0xaa;
    b
}

pub(super) fn fs_info(g: &Geometry, free: u32, next_free: u32) -> Vec<u8> {
    let mut b = vec![0u8; g.sector_size as usize];
    b[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    b[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    b[488..492].copy_from_slice(&free.to_le_bytes());
    b[492..496].copy_from_slice(&next_free.to_le_bytes());
    b[508..512].copy_from_slice(&0xaa55_0000u32.to_le_bytes());
    b
}

pub(super) fn add_bios_code(boot: &mut [u8]) {
    boot[90..510].copy_from_slice(&VBR_CODE[90..510]);
}

pub(super) fn reserved_region(g: &Geometry, boot: &[u8], info: &[u8], bios: bool) -> Vec<u8> {
    let ss = g.sector_size as usize;
    let mut r = vec![0u8; g.reserved_sectors as usize * ss];
    for (sector, data) in
        [(0, boot), (FS_INFO_SECTOR, info), (BACKUP_BOOT_SECTOR, boot), (BACKUP_BOOT_SECTOR + 1, info)]
    {
        r[sector * ss..(sector + 1) * ss].copy_from_slice(data);
    }
    if bios {
        r[STAGE2_SECTOR * ss..STAGE2_SECTOR * ss + 1024].copy_from_slice(&VBR_CODE[512..1536]);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_sizes_follow_microsoft_table() {
        for (disk, cs) in [
            (64 * MIB, 512),
            (128 * MIB, 1024),
            (256 * MIB, 2048),
            (GIB, 4096),
            (8 * GIB, 4096),
            (8 * GIB + 2 * MIB, 8192),
            (16 * GIB, 8192),
            (32 * GIB, 16384),
            (40 * GIB, 32768),
            (2 * 1024 * GIB, 32768),
        ] {
            let g = compute(disk, 512).unwrap();
            assert_eq!(g.cluster_size, cs, "{disk}");
            assert!(g.clusters as u64 >= MIN_CLUSTERS);
            assert!(g.fat_bytes() / 4 >= g.clusters as u64 + 2);
            assert_eq!(g.data_offset % g.cluster_size as u64, 0);
            assert!(g.reserved_sectors as u64 >= MIN_RESERVED);
            assert!(g.data_offset + g.clusters as u64 * g.cluster_size as u64 <= disk);
        }
    }

    #[test]
    fn mbr_limit_and_small_disks() {
        let g = compute(3 * 1024 * GIB, 512).unwrap();
        assert_eq!(g.partition_offset + g.partition_size, MBR_LIMIT);
        assert!(compute(32 * MIB, 512).is_err());
        assert!(compute(64 * MIB, 4096).is_err());
        let g = compute(GIB, 4096).unwrap();
        assert_eq!((g.sector_size, g.cluster_size), (4096, 4096));
        assert!(compute(GIB, 1024).is_err());
        assert!(compute(GIB + 512, 4096).is_err());
    }

    #[test]
    fn chs_values() {
        assert_eq!(chs(2048), [32, 33, 0]);
        assert_eq!(chs(256 * 1024 * 1024), [0xfe, 0xff, 0xff]);
    }
}
