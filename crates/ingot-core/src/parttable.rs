pub const BASIC_DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
pub const LINUX_DATA: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
pub const ENTRIES_BYTES: u64 = 128 * 128;

pub fn guid_bytes(text: &str) -> [u8; 16] {
    let hex: Vec<u8> = text
        .chars()
        .filter(|c| *c != '-')
        .collect::<Vec<_>>()
        .chunks(2)
        .map(|p| u8::from_str_radix(&p.iter().collect::<String>(), 16).unwrap_or(0))
        .collect();
    let mut g = [0u8; 16];
    g[0..4].copy_from_slice(&[hex[3], hex[2], hex[1], hex[0]]);
    g[4..6].copy_from_slice(&[hex[5], hex[4]]);
    g[6..8].copy_from_slice(&[hex[7], hex[6]]);
    g[8..16].copy_from_slice(&hex[8..16]);
    g
}

pub fn random_guid(seed: u64) -> [u8; 16] {
    let mut g = xxhash_rust::xxh3::xxh3_128(&seed.to_le_bytes()).to_le_bytes();
    g[7] = (g[7] & 0x0f) | 0x40;
    g[8] = (g[8] & 0x3f) | 0x80;
    g
}

pub fn chs(lba: u64) -> [u8; 3] {
    let c = lba / (255 * 63);
    if c > 1023 {
        return [0xfe, 0xff, 0xff];
    }
    let h = (lba / 63) % 255;
    let s = lba % 63 + 1;
    [h as u8, (s as u8) | ((c >> 2) as u8 & 0xc0), c as u8]
}

pub fn mbr_entry(m: &mut [u8], slot: usize, start: u64, count: u64, ptype: u8, active: bool) {
    let p = &mut m[446 + slot * 16..462 + slot * 16];
    p[0] = if active { 0x80 } else { 0 };
    p[1..4].copy_from_slice(&chs(start));
    p[4] = ptype;
    p[5..8].copy_from_slice(&chs(start + count - 1));
    p[8..12].copy_from_slice(&(start as u32).to_le_bytes());
    p[12..16].copy_from_slice(&(count as u32).to_le_bytes());
}

pub fn mbr(ss: u64, signature: u32, code: Option<&[u8; 440]>, parts: &[(u64, u64, u8, bool)]) -> Vec<u8> {
    let mut m = vec![0u8; ss as usize];
    match code {
        Some(c) => m[..440].copy_from_slice(c),
        None => m[..5].copy_from_slice(&[0xcd, 0x18, 0xf4, 0xeb, 0xfd]),
    }
    m[440..444].copy_from_slice(&signature.to_le_bytes());
    for (i, (start, count, ptype, active)) in parts.iter().enumerate() {
        mbr_entry(&mut m, i, *start, *count, *ptype, *active);
    }
    m[510] = 0x55;
    m[511] = 0xaa;
    m
}

pub struct GptPart<'a> {
    pub type_guid: &'a str,
    pub first: u64,
    pub last: u64,
    pub name: &'a str,
    pub attributes: u64,
}

pub struct Gpt {
    pub head: Vec<u8>,
    pub backup_offset: u64,
    pub backup: Vec<u8>,
}

pub fn last_usable(disk_size: u64, ss: u64) -> u64 {
    disk_size / ss - 2 - ENTRIES_BYTES / ss
}

pub fn gpt(disk_size: u64, ss: u64, seed: u64, parts: &[GptPart<'_>]) -> Gpt {
    let n = disk_size / ss;
    let entry_sectors = ENTRIES_BYTES / ss;
    let first_usable = 2 + entry_sectors;
    let last = last_usable(disk_size, ss);
    let mut entries = vec![0u8; ENTRIES_BYTES as usize];
    for (i, p) in parts.iter().enumerate() {
        let e = &mut entries[i * 128..(i + 1) * 128];
        e[0..16].copy_from_slice(&guid_bytes(p.type_guid));
        e[16..32].copy_from_slice(&random_guid(seed ^ (0x5041_5254 + i as u64)));
        e[32..40].copy_from_slice(&p.first.to_le_bytes());
        e[40..48].copy_from_slice(&p.last.to_le_bytes());
        e[48..56].copy_from_slice(&p.attributes.to_le_bytes());
        for (j, u) in p.name.encode_utf16().take(36).enumerate() {
            e[56 + j * 2..58 + j * 2].copy_from_slice(&u.to_le_bytes());
        }
    }
    let entries_crc = crc32fast::hash(&entries);
    let disk_guid = random_guid(seed ^ 0x4449_534b);
    let header = |mine: u64, alt: u64, entries_lba: u64| {
        let mut h = vec![0u8; ss as usize];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&mine.to_le_bytes());
        h[32..40].copy_from_slice(&alt.to_le_bytes());
        h[40..48].copy_from_slice(&first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&last.to_le_bytes());
        h[56..72].copy_from_slice(&disk_guid);
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let crc = crc32fast::hash(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    };
    let mut pmbr = vec![0u8; ss as usize];
    pmbr[..5].copy_from_slice(&[0xcd, 0x18, 0xf4, 0xeb, 0xfd]);
    let p = &mut pmbr[446..462];
    p[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    p[4] = 0xee;
    p[5..8].copy_from_slice(&[0xff, 0xff, 0xff]);
    p[8..12].copy_from_slice(&1u32.to_le_bytes());
    p[12..16].copy_from_slice(&((n - 1).min(u32::MAX as u64) as u32).to_le_bytes());
    pmbr[510] = 0x55;
    pmbr[511] = 0xaa;
    let mut head = pmbr;
    head.extend_from_slice(&header(1, n - 1, 2));
    head.extend_from_slice(&entries);
    let backup_entries_lba = n - 1 - entry_sectors;
    let mut backup = entries;
    backup.extend_from_slice(&header(n - 1, 1, backup_entries_lba));
    Gpt { head, backup_offset: backup_entries_lba * ss, backup }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt_crcs_and_layout() {
        let disk = 64u64 << 20;
        let g = gpt(disk, 512, 7, &[GptPart { type_guid: BASIC_DATA, first: 2048, last: 120_000, name: "X", attributes: 0 }]);
        assert_eq!(g.head.len(), 512 * 34);
        assert_eq!(&g.head[512..520], b"EFI PART");
        assert_eq!(g.backup_offset + g.backup.len() as u64, disk);
        let h = &g.head[512..1024];
        let mut z = h[..92].to_vec();
        z[16..20].fill(0);
        assert_eq!(crc32fast::hash(&z).to_le_bytes(), h[16..20]);
        assert_eq!(crc32fast::hash(&g.head[1024..]).to_le_bytes(), h[88..92]);
        assert_eq!(&g.head[1024..1028], &[0xa2, 0xa0, 0xd0, 0xeb]);
    }
}
