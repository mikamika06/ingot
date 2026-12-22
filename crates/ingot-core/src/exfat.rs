use crate::Error;

const MIB: u64 = 1 << 20;
const MIN_CLUSTER: u64 = 512;
const MAX_CLUSTER: u64 = 32 << 20;

pub fn default_cluster(volume: u64) -> u32 {
    if volume <= 256 * MIB {
        4096
    } else if volume <= 32 << 30 {
        32 << 10
    } else {
        128 << 10
    }
}

pub fn valid_clusters(volume: u64, sector: u64) -> Vec<u32> {
    let mut out = Vec::new();
    let mut cs = MIN_CLUSTER.max(sector);
    while cs <= MAX_CLUSTER.min(volume / 64) {
        if fit(volume, sector, cs).is_some() {
            out.push(cs as u32);
        }
        cs *= 2;
    }
    out
}

#[derive(Clone, Debug)]
pub struct ExfatGeometry {
    pub sector: u64,
    pub cluster: u64,
    pub volume_sectors: u64,
    pub fat_offset: u64,
    pub fat_length: u64,
    pub heap_offset: u64,
    pub clusters: u64,
}

fn fit(volume: u64, sector: u64, cluster: u64) -> Option<ExfatGeometry> {
    let volume_sectors = volume / sector;
    let spc = cluster / sector;
    let align = (MIB / sector).max(spc);
    let fat_offset = (24u64).div_ceil(align) * align;
    let mut clusters = volume_sectors.saturating_sub(fat_offset) / spc;
    for _ in 0..4 {
        let fat_length = ((clusters + 2) * 4).div_ceil(sector);
        let heap_offset = (fat_offset + fat_length).div_ceil(align) * align;
        if heap_offset >= volume_sectors {
            return None;
        }
        let c = (volume_sectors - heap_offset) / spc;
        if c == clusters {
            break;
        }
        clusters = c;
    }
    let fat_length = ((clusters + 2) * 4).div_ceil(sector);
    let heap_offset = (fat_offset + fat_length).div_ceil(align) * align;
    if clusters < 16 || clusters > 0xffff_fff5 || heap_offset + clusters * spc > volume_sectors {
        return None;
    }
    Some(ExfatGeometry { sector, cluster, volume_sectors, fat_offset, fat_length, heap_offset, clusters })
}

pub fn geometry(volume: u64, sector: u64, cluster: Option<u32>) -> Result<ExfatGeometry, Error> {
    let cs = cluster.map(u64::from).unwrap_or_else(|| default_cluster(volume) as u64).max(sector);
    if !cs.is_power_of_two() || !(MIN_CLUSTER..=MAX_CLUSTER).contains(&cs) {
        return Err(Error::Image(format!("An exFAT cluster must be a power of two from 512 bytes to 32 MB; {cs} is not allowed.")));
    }
    fit(volume, sector, cs).ok_or_else(|| {
        Error::Image(format!("The drive ({}) is too small for exFAT with {} clusters.", crate::human_bytes(volume), crate::human_bytes(cs)))
    })
}

fn upcase_table() -> Vec<u8> {
    let mut map: Vec<u16> = Vec::with_capacity(0x10000);
    for c in 0u32..0x10000 {
        let up = char::from_u32(c)
            .map(|ch| {
                let mut it = ch.to_uppercase();
                match (it.next(), it.next()) {
                    (Some(u), None) if (u as u32) < 0x10000 => u as u32,
                    _ => c,
                }
            })
            .unwrap_or(c);
        map.push(up as u16);
    }
    let mut out: Vec<u16> = Vec::new();
    let mut i = 0usize;
    while i < map.len() {
        if map[i] as usize == i {
            let mut j = i;
            while j < map.len() && map[j] as usize == j {
                j += 1;
            }
            let run = j - i;
            if run > 2 {
                out.push(0xffff);
                out.push(run as u16);
            } else {
                for k in i..j {
                    out.push(k as u16);
                }
            }
            i = j;
        } else {
            out.push(map[i]);
            i += 1;
        }
    }
    out.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn table_checksum(data: &[u8]) -> u32 {
    data.iter().fold(0u32, |c, &b| c.rotate_right(1).wrapping_add(b as u32))
}

fn boot_checksum(region: &[u8]) -> u32 {
    region
        .iter()
        .enumerate()
        .filter(|(i, _)| !matches!(i, 106 | 107 | 112))
        .fold(0u32, |c, (_, &b)| c.rotate_right(1).wrapping_add(b as u32))
}

pub fn label_units(label: &str) -> Vec<u16> {
    label.encode_utf16().take(11).collect()
}

pub fn build(g: &ExfatGeometry, partition_offset: u64, label: &str, serial: u32) -> Vec<(u64, Vec<u8>)> {
    let ss = g.sector as usize;
    let spc = g.cluster / g.sector;
    let shift = |v: u64| v.trailing_zeros() as u8;
    let mut boot = vec![0u8; ss];
    boot[0..3].copy_from_slice(&[0xeb, 0x76, 0x90]);
    boot[3..11].copy_from_slice(b"EXFAT   ");
    boot[64..72].copy_from_slice(&(partition_offset / g.sector).to_le_bytes());
    boot[72..80].copy_from_slice(&g.volume_sectors.to_le_bytes());
    boot[80..84].copy_from_slice(&(g.fat_offset as u32).to_le_bytes());
    boot[84..88].copy_from_slice(&(g.fat_length as u32).to_le_bytes());
    boot[88..92].copy_from_slice(&(g.heap_offset as u32).to_le_bytes());
    boot[92..96].copy_from_slice(&(g.clusters as u32).to_le_bytes());
    let bitmap_len = g.clusters.div_ceil(8);
    let upcase = upcase_table();
    let bitmap_clusters = bitmap_len.div_ceil(g.cluster);
    let upcase_clusters = (upcase.len() as u64).div_ceil(g.cluster);
    let bitmap_first = 2u64;
    let upcase_first = bitmap_first + bitmap_clusters;
    let root_first = upcase_first + upcase_clusters;
    let used = bitmap_clusters + upcase_clusters + 1;
    boot[96..100].copy_from_slice(&(root_first as u32).to_le_bytes());
    boot[100..104].copy_from_slice(&serial.to_le_bytes());
    boot[104..106].copy_from_slice(&0x0100u16.to_le_bytes());
    boot[108] = shift(g.sector);
    boot[109] = shift(spc);
    boot[110] = 1;
    boot[111] = 0x80;
    boot[112] = ((used * 100) / g.clusters).min(100) as u8;
    boot[120..123].copy_from_slice(&[0xf4, 0xeb, 0xfd]);
    boot[510] = 0x55;
    boot[511] = 0xaa;
    let mut region = vec![0u8; ss * 12];
    region[..ss].copy_from_slice(&boot);
    for s in 1..9 {
        region[s * ss + ss - 2] = 0x55;
        region[s * ss + ss - 1] = 0xaa;
    }
    let sum = boot_checksum(&region[..ss * 11]);
    for chunk in region[ss * 11..].chunks_mut(4) {
        chunk.copy_from_slice(&sum.to_le_bytes());
    }
    let mut out = Vec::new();
    out.push((partition_offset, region.clone()));
    out.push((partition_offset + 12 * ss as u64, region));

    let mut fat = vec![0u8; (((root_first + 1) * 4).div_ceil(g.sector) * g.sector) as usize];
    let mut set = |i: u64, v: u32| fat[(i * 4) as usize..(i * 4 + 4) as usize].copy_from_slice(&v.to_le_bytes());
    set(0, 0xffff_fff8);
    set(1, 0xffff_ffff);
    for (first, count) in [(bitmap_first, bitmap_clusters), (upcase_first, upcase_clusters), (root_first, 1)] {
        for k in 0..count {
            let c = first + k;
            set(c, if k + 1 == count { 0xffff_ffff } else { (c + 1) as u32 });
        }
    }
    out.push((partition_offset + g.fat_offset * g.sector, fat));

    let heap = partition_offset + g.heap_offset * g.sector;
    let cluster_at = |c: u64| heap + (c - 2) * g.cluster;
    let mut bitmap = vec![0u8; (bitmap_clusters * g.cluster) as usize];
    for c in 0..used {
        bitmap[(c / 8) as usize] |= 1 << (c % 8);
    }
    out.push((cluster_at(bitmap_first), bitmap));
    let mut up = upcase.clone();
    up.resize((upcase_clusters * g.cluster) as usize, 0);
    out.push((cluster_at(upcase_first), up));

    let mut root = vec![0u8; g.cluster as usize];
    let mut at = 0;
    let units = label_units(label);
    if !units.is_empty() {
        root[0] = 0x83;
        root[1] = units.len() as u8;
        for (i, u) in units.iter().enumerate() {
            root[2 + i * 2..4 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        at = 32;
    }
    root[at] = 0x81;
    root[at + 20..at + 24].copy_from_slice(&(bitmap_first as u32).to_le_bytes());
    root[at + 24..at + 32].copy_from_slice(&bitmap_len.to_le_bytes());
    at += 32;
    root[at] = 0x82;
    root[at + 4..at + 8].copy_from_slice(&table_checksum(&upcase).to_le_bytes());
    root[at + 20..at + 24].copy_from_slice(&(upcase_first as u32).to_le_bytes());
    root[at + 24..at + 32].copy_from_slice(&(upcase.len() as u64).to_le_bytes());
    out.push((cluster_at(root_first), root));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_and_checksums() {
        let g = geometry(8 << 30, 512, None).unwrap();
        assert_eq!(g.cluster, 32 << 10);
        assert_eq!(g.heap_offset % (MIB / 512), 0);
        assert!(g.heap_offset + g.clusters * 64 <= g.volume_sectors);
        let regions = build(&g, MIB, "DATA", 0x1234_5678);
        let boot = &regions[0].1;
        let sum = boot_checksum(&boot[..512 * 11]);
        assert_eq!(&boot[512 * 11..512 * 11 + 4], &sum.to_le_bytes());
        assert_eq!(regions[0].1, regions[1].1);
        let up = upcase_table();
        assert!(up.len() < 8000);
        assert!(!valid_clusters(8 << 30, 512).is_empty());
    }
}
