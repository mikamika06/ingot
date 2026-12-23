use crate::Error;

const BLOCK: u64 = 4096;
const BLOCKS_PER_GROUP: u64 = 32768;
const INODE_SIZE: u64 = 256;
const BYTES_PER_INODE: u64 = 32768;
const ROOT_INO: u32 = 2;
const JOURNAL_INO: u32 = 8;
const LOST_FOUND_INO: u32 = 11;
const FIRST_INO: u32 = 11;

#[derive(Clone, Debug)]
pub enum Region {
    Bytes(u64, Vec<u8>),
    Zero(u64, u64),
}

pub struct FileSpec<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
}

fn has_super(g: u64) -> bool {
    if g <= 1 {
        return true;
    }
    for p in [3u64, 5, 7] {
        let mut x = p;
        while x < g {
            x *= p;
        }
        if x == g {
            return true;
        }
    }
    false
}

fn journal_blocks(total: u64) -> u64 {
    match total {
        t if t < 32768 => 1024,
        t if t < 256 * 1024 => 4096,
        t if t < 512 * 1024 => 8192,
        t if t < 4096 * 1024 => 16384,
        _ => 32768,
    }
}

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn be32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}

fn set_bit(b: &mut [u8], i: u64) {
    b[(i / 8) as usize] |= 1 << (i % 8);
}

fn extent_iblock(start: u64, len: u64) -> [u8; 60] {
    let mut i = [0u8; 60];
    put16(&mut i, 0, 0xf30a);
    put16(&mut i, 2, 1);
    put16(&mut i, 4, 4);
    put16(&mut i, 6, 0);
    put32(&mut i, 12, 0);
    put16(&mut i, 16, len as u16);
    put16(&mut i, 18, (start >> 32) as u16);
    put32(&mut i, 20, start as u32);
    i
}

fn inode(mode: u16, size: u64, links: u16, blocks: u64, iblock: &[u8; 60], now: u32) -> Vec<u8> {
    let mut n = vec![0u8; INODE_SIZE as usize];
    put16(&mut n, 0, mode);
    put32(&mut n, 4, size as u32);
    put32(&mut n, 8, now);
    put32(&mut n, 12, now);
    put32(&mut n, 16, now);
    put16(&mut n, 26, links);
    put32(&mut n, 28, (blocks * (BLOCK / 512)) as u32);
    put32(&mut n, 32, 0x80000);
    n[40..100].copy_from_slice(iblock);
    put32(&mut n, 108, (size >> 32) as u32);
    put16(&mut n, 128, 32);
    put32(&mut n, 144, now);
    n
}

fn dirent(buf: &mut [u8], at: usize, ino: u32, rec_len: u16, name: &str, ftype: u8) -> usize {
    put32(buf, at, ino);
    put16(buf, at + 4, rec_len);
    buf[at + 6] = name.len() as u8;
    buf[at + 7] = ftype;
    buf[at + 8..at + 8 + name.len()].copy_from_slice(name.as_bytes());
    at + rec_len as usize
}

fn rec(name: &str) -> u16 {
    ((8 + name.len()).div_ceil(4) * 4) as u16
}

pub fn build(bytes: u64, label: &str, uuid: [u8; 16], now: u32, files: &[FileSpec<'_>]) -> Result<Vec<Region>, Error> {
    let total = bytes / BLOCK;
    if total < 8192 {
        return Err(Error::Image("The persistence partition must be at least 32 MB.".into()));
    }
    if total > u32::MAX as u64 {
        return Err(Error::Image("The persistence partition is too large.".into()));
    }
    let groups = total.div_ceil(BLOCKS_PER_GROUP);
    let gdt_blocks = (groups * 32).div_ceil(BLOCK);
    let mut ipg = ((total * BLOCK / BYTES_PER_INODE) / groups).div_ceil(16) * 16;
    ipg = ipg.clamp(16, 8 * BLOCK);
    let itable_blocks = ipg * INODE_SIZE / BLOCK;
    let inodes = ipg * groups;
    let jblocks = journal_blocks(total);

    let mut layout = Vec::new();
    let mut used_per_group = vec![0u64; groups as usize];
    for g in 0..groups {
        let start = g * BLOCKS_PER_GROUP;
        let len = (total - start).min(BLOCKS_PER_GROUP);
        let meta = if has_super(g) { 1 + gdt_blocks } else { 0 };
        let bb = start + meta;
        let ib = bb + 1;
        let it = ib + 1;
        let first_free = it + itable_blocks;
        if first_free - start >= len {
            return Err(Error::Image("The persistence partition size leaves a block group too small; choose another size.".into()));
        }
        used_per_group[g as usize] = first_free - start;
        layout.push((bb, ib, it, start, len));
    }
    let g0_free = layout[0].2 + itable_blocks;
    let root_block = g0_free;
    let lf_block = root_block + 1;
    let mut next = lf_block + 1;
    let mut file_blocks = Vec::new();
    for f in files {
        let n = (f.data.len() as u64).div_ceil(BLOCK).max(1);
        file_blocks.push((next, n));
        next += n;
    }
    let journal_start = next;
    let journal_end = journal_start + jblocks;
    if journal_end > BLOCKS_PER_GROUP.min(total) {
        return Err(Error::Image("The persistence partition is too small for a journal.".into()));
    }
    used_per_group[0] = journal_end;

    let mut regions = Vec::new();
    let mut free_blocks_total = 0u64;
    let mut free_inodes_total = 0u64;
    let mut gdt = vec![0u8; (gdt_blocks * BLOCK) as usize];
    for (g, &(bb, ib, it, start, len)) in layout.iter().enumerate() {
        let used = used_per_group[g];
        let mut bbm = vec![0u8; BLOCK as usize];
        for i in 0..used {
            set_bit(&mut bbm, i);
        }
        for i in len..BLOCKS_PER_GROUP {
            set_bit(&mut bbm, i);
        }
        let free_b = len - used;
        free_blocks_total += free_b;
        let mut ibm = vec![0u8; BLOCK as usize];
        let used_inodes = if g == 0 { FIRST_INO as u64 + files.len() as u64 } else { 0 };
        for i in 0..used_inodes {
            set_bit(&mut ibm, i);
        }
        for i in ipg..BLOCK * 8 {
            set_bit(&mut ibm, i);
        }
        let free_i = ipg - used_inodes;
        free_inodes_total += free_i;
        let d = &mut gdt[g * 32..g * 32 + 32];
        put32(d, 0, bb as u32);
        put32(d, 4, ib as u32);
        put32(d, 8, it as u32);
        put16(d, 12, free_b as u16);
        put16(d, 14, free_i as u16);
        put16(d, 16, if g == 0 { 2 } else { 0 });
        put16(d, 18, 0x0004);
        regions.push(Region::Bytes(bb * BLOCK, bbm));
        regions.push(Region::Bytes(ib * BLOCK, ibm));
        let skip = if g == 0 { ((FIRST_INO as u64 + files.len() as u64) * INODE_SIZE as u64).div_ceil(BLOCK) } else { 0 };
        if itable_blocks > skip {
            regions.push(Region::Zero((it + skip) * BLOCK, (itable_blocks - skip) * BLOCK));
        }
        let _ = start;
    }

    let mut sb = vec![0u8; 1024];
    put32(&mut sb, 0, inodes as u32);
    put32(&mut sb, 4, total as u32);
    put32(&mut sb, 8, 0);
    put32(&mut sb, 12, free_blocks_total as u32);
    put32(&mut sb, 16, free_inodes_total as u32);
    put32(&mut sb, 20, 0);
    put32(&mut sb, 24, 2);
    put32(&mut sb, 28, 2);
    put32(&mut sb, 32, BLOCKS_PER_GROUP as u32);
    put32(&mut sb, 36, BLOCKS_PER_GROUP as u32);
    put32(&mut sb, 40, ipg as u32);
    put32(&mut sb, 48, now);
    put16(&mut sb, 54, 0xffff);
    put16(&mut sb, 56, 0xef53);
    put16(&mut sb, 58, 1);
    put16(&mut sb, 60, 1);
    put32(&mut sb, 64, now);
    put32(&mut sb, 76, 1);
    put32(&mut sb, 84, FIRST_INO);
    put16(&mut sb, 88, INODE_SIZE as u16);
    put32(&mut sb, 92, 0x0004 | 0x0008 | 0x0020);
    put32(&mut sb, 96, 0x0002 | 0x0040);
    put32(&mut sb, 100, 0x0001 | 0x0002 | 0x0008 | 0x0020 | 0x0040);
    sb[104..120].copy_from_slice(&uuid);
    let lb = label.as_bytes();
    sb[120..120 + lb.len().min(16)].copy_from_slice(&lb[..lb.len().min(16)]);
    put32(&mut sb, 224, JOURNAL_INO);
    let seed = xxhash_rust::xxh3::xxh3_128(&uuid).to_le_bytes();
    sb[236..252].copy_from_slice(&seed);
    sb[252] = 1;
    sb[253] = 1;
    let jiblock = extent_iblock(journal_start, jblocks);
    sb[268..328].copy_from_slice(&jiblock);
    put32(&mut sb, 328, 0);
    put32(&mut sb, 332, (jblocks * BLOCK) as u32);
    put32(&mut sb, 256, 0x000c);
    put32(&mut sb, 264, now);
    put16(&mut sb, 348, 32);
    put16(&mut sb, 350, 32);
    put32(&mut sb, 352, 0x0002);

    for (g, &(_, _, _, start, _)) in layout.iter().enumerate() {
        if !has_super(g as u64) {
            continue;
        }
        let mut s = sb.clone();
        put16(&mut s, 90, g as u16);
        let mut head = vec![0u8; ((1 + gdt_blocks) * BLOCK) as usize];
        if g == 0 {
            head[1024..2048].copy_from_slice(&s);
        } else {
            head[0..1024].copy_from_slice(&s);
        }
        head[BLOCK as usize..].copy_from_slice(&gdt);
        regions.push(Region::Bytes(start * BLOCK, head));
    }

    let it0 = layout[0].2;
    let mut itab = vec![0u8; ((FIRST_INO as u64 + files.len() as u64) * INODE_SIZE as u64).div_ceil(BLOCK) as usize * BLOCK as usize];
    let mut put_inode = |ino: u32, data: Vec<u8>| {
        let o = (ino as usize - 1) * INODE_SIZE as usize;
        itab[o..o + INODE_SIZE as usize].copy_from_slice(&data);
    };
    put_inode(ROOT_INO, inode(0o40755, BLOCK, 3, 1, &extent_iblock(root_block, 1), now));
    put_inode(LOST_FOUND_INO, inode(0o40700, BLOCK, 2, 1, &extent_iblock(lf_block, 1), now));
    put_inode(JOURNAL_INO, inode(0o100600, jblocks * BLOCK, 1, jblocks, &jiblock, now));
    for (i, f) in files.iter().enumerate() {
        let (b, n) = file_blocks[i];
        put_inode(FIRST_INO + 1 + i as u32, inode(0o100644, f.data.len() as u64, 1, n, &extent_iblock(b, n), now));
    }
    regions.push(Region::Bytes(it0 * BLOCK, itab));

    let mut root = vec![0u8; BLOCK as usize];
    let mut at = dirent(&mut root, 0, ROOT_INO, 12, ".", 2);
    at = dirent(&mut root, at, ROOT_INO, 12, "..", 2);
    let mut names: Vec<(u32, &str, u8)> = vec![(LOST_FOUND_INO, "lost+found", 2)];
    for (i, f) in files.iter().enumerate() {
        names.push((FIRST_INO + 1 + i as u32, f.name, 1));
    }
    for (k, (ino, name, ft)) in names.iter().enumerate() {
        let len = if k + 1 == names.len() { (BLOCK as usize - at) as u16 } else { rec(name) };
        at = dirent(&mut root, at, *ino, len, name, *ft);
    }
    regions.push(Region::Bytes(root_block * BLOCK, root));
    let mut lf = vec![0u8; BLOCK as usize];
    let at = dirent(&mut lf, 0, LOST_FOUND_INO, 12, ".", 2);
    dirent(&mut lf, at, ROOT_INO, (BLOCK - 12) as u16, "..", 2);
    regions.push(Region::Bytes(lf_block * BLOCK, lf));
    for (i, f) in files.iter().enumerate() {
        let (b, n) = file_blocks[i];
        let mut d = f.data.to_vec();
        d.resize((n * BLOCK) as usize, 0);
        regions.push(Region::Bytes(b * BLOCK, d));
    }

    let mut jsb = vec![0u8; BLOCK as usize];
    be32(&mut jsb, 0, 0xc03b_3998);
    be32(&mut jsb, 4, 4);
    be32(&mut jsb, 8, 0);
    be32(&mut jsb, 12, BLOCK as u32);
    be32(&mut jsb, 16, jblocks as u32);
    be32(&mut jsb, 20, 1);
    be32(&mut jsb, 24, 1);
    be32(&mut jsb, 28, 0);
    be32(&mut jsb, 64, 1);
    regions.push(Region::Bytes(journal_start * BLOCK, jsb));
    regions.push(Region::Zero((journal_start + 1) * BLOCK, 7 * BLOCK));
    Ok(regions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_super_groups() {
        let with: Vec<u64> = (0..60).filter(|g| has_super(*g)).collect();
        assert_eq!(with, vec![0, 1, 3, 5, 7, 9, 25, 27, 49]);
    }

    #[test]
    fn regions_never_overlap() {
        for size in [256u64 << 20, 4300 << 20, 9 << 30] {
            let files = [FileSpec { name: "persistence.conf", data: b"/ union\n" }];
            let r = build(size, "writable", [7; 16], 1_800_000_000, &files).unwrap();
            let mut spans: Vec<(u64, u64)> = r
                .iter()
                .map(|x| match x {
                    Region::Bytes(o, d) => (*o, *o + d.len() as u64),
                    Region::Zero(o, n) => (*o, *o + *n),
                })
                .collect();
            spans.sort();
            for w in spans.windows(2) {
                assert!(w[0].1 <= w[1].0, "overlap {:?} {:?} at size {size}", w[0], w[1]);
            }
        }
    }

    #[test]
    fn builds_small_volume() {
        let r = build(256 << 20, "writable", [7; 16], 1_800_000_000, &[]).unwrap();
        assert!(r.iter().any(|x| matches!(x, Region::Bytes(1024.., _) | Region::Bytes(0, _))));
    }
}
