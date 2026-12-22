use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Display;

use super::{
    Builder, Extent, FsKind, Image, IsoTree, MAX_DEPTH, MAX_DIR_BYTES, MAX_FILE_EXTENTS, image_err, push_extent,
    trim_extents,
};
use crate::Error;

const FS: &str = "UDF";
const MAX_VDS_BLOCKS: u64 = 256;
const MAX_VDS_HOPS: usize = 16;
const MAX_PARTITION_MAPS: usize = 64;
const MAX_AED_HOPS: usize = 1 << 16;
const MAX_TOTAL_AED_READS: u64 = 1 << 20;
const MAX_INDIRECT_HOPS: usize = 8;
const MAX_TOTAL_DIR_BYTES: u64 = 1 << 30;

const TAG_AVDP: u16 = 2;
const TAG_PVD: u16 = 1;
const TAG_VDP: u16 = 3;
const TAG_PD: u16 = 5;
const TAG_LVD: u16 = 6;
const TAG_TD: u16 = 8;
const TAG_FSD: u16 = 256;
const TAG_FID: u16 = 257;
const TAG_AED: u16 = 258;
const TAG_IE: u16 = 259;
const TAG_FE: u16 = 261;
const TAG_EFE: u16 = 266;

fn err(msg: impl Display) -> Error {
    image_err(FS, msg)
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn u64le(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

pub(crate) fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

fn tag(b: &[u8], location: Option<u32>, what: &str) -> Result<u16, Error> {
    if b.len() < 16 {
        return Err(err(format!("{what} is cut short")));
    }
    let sum = b[..16].iter().enumerate().filter(|&(i, _)| i != 4).fold(0u8, |a, (_, &x)| a.wrapping_add(x));
    if sum != b[4] {
        return Err(err(format!("{what} has a bad tag checksum")));
    }
    let crc_len = u16le(b, 10) as usize;
    if crc_len > 0 {
        let data =
            b.get(16..16 + crc_len).ok_or_else(|| err(format!("{what} claims a CRC over more bytes than it holds")))?;
        if crc16(data) != u16le(b, 8) {
            return Err(err(format!("{what} fails its CRC check")));
        }
    }
    if let Some(loc) = location
        && u32le(b, 12) != loc
    {
        return Err(err(format!("{what} read from block {loc} says it belongs at block {}", u32le(b, 12))));
    }
    Ok(u16le(b, 0))
}

fn cs0(b: &[u8], lossy: bool) -> Result<String, Error> {
    let Some((&comp, rest)) = b.split_first() else {
        return Ok(String::new());
    };
    match comp {
        8 | 254 => Ok(rest.iter().map(|&c| char::from(c)).collect()),
        16 | 255 => {
            if rest.len() % 2 != 0 && !lossy {
                return Err(err("a 16-bit name has an odd number of bytes"));
            }
            let units = rest.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c));
            Ok(char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect())
        }
        _ if lossy => Ok(String::new()),
        _ => Err(err(format!("a name uses unknown character compression {comp}"))),
    }
}

fn dstring(b: &[u8]) -> String {
    let Some((&n, body)) = b.split_last() else {
        return String::new();
    };
    let n = n as usize;
    if n == 0 || n > body.len() {
        return String::new();
    }
    cs0(&body[..n], true).unwrap_or_default().trim_end_matches(['\0', ' ']).to_string()
}

fn entity_ident(b: &[u8]) -> &[u8] {
    let id = &b[1..24];
    let end = id.iter().position(|&c| c == 0).unwrap_or(id.len());
    &id[..end]
}

struct Anchor {
    bs: u64,
    main: (u32, u32),
    reserve: (u32, u32),
}

fn find_anchor(img: &Image) -> Option<Anchor> {
    for bs in [2048u64, 512, 4096, 1024] {
        let blocks = img.len / bs;
        if blocks <= 256 {
            continue;
        }
        let mut cands = vec![256u64, blocks - 1];
        if blocks > 512 {
            cands.push(blocks - 257);
            cands.push(512);
        }
        for loc in cands {
            if loc > u64::from(u32::MAX) {
                continue;
            }
            let Some(b) = img.try_read(loc * bs, 512) else { continue };
            if tag(&b, Some(loc as u32), "anchor").ok() == Some(TAG_AVDP) {
                return Some(Anchor {
                    bs,
                    main: (u32le(&b, 16), u32le(&b, 20)),
                    reserve: (u32le(&b, 24), u32le(&b, 28)),
                });
            }
        }
    }
    None
}

fn announces_udf(img: &Image) -> bool {
    for i in 0..64u64 {
        let Some(b) = img.try_read(32768 + i * 2048, 7) else { break };
        match &b[1..6] {
            b"NSR02" | b"NSR03" => return true,
            b"BEA01" | b"TEA01" | b"CD001" | b"BOOT2" | b"CDW02" => {}
            _ => break,
        }
    }
    false
}

#[derive(Default)]
struct Vds {
    pvd: Option<(u32, Vec<u8>)>,
    lvd: Option<(u32, Vec<u8>)>,
    pds: BTreeMap<u16, (u32, Vec<u8>)>,
}

fn keep_newer(slot: &mut Option<(u32, Vec<u8>)>, seq: u32, b: Vec<u8>) {
    if slot.as_ref().is_none_or(|(s, _)| seq >= *s) {
        *slot = Some((seq, b));
    }
}

fn read_vds(img: &Image, bs: u64, extent: (u32, u32)) -> Result<Vds, Error> {
    let mut vds = Vds::default();
    let mut loc = u64::from(extent.1);
    let mut blocks = (u64::from(extent.0) / bs).min(MAX_VDS_BLOCKS);
    let mut hops = 0;
    let mut seen = HashSet::new();
    loop {
        let mut next = None;
        for block in loc..loc + blocks {
            if block > u64::from(u32::MAX) || !seen.insert(block) {
                return Err(err("the volume descriptor sequence loops"));
            }
            let b = img.read(block * bs, bs as usize, FS, "a volume descriptor")?;
            let Ok(id) = tag(&b, Some(block as u32), "a volume descriptor") else { break };
            let seq = u32le(&b, 16);
            match id {
                TAG_PVD => keep_newer(&mut vds.pvd, seq, b),
                TAG_LVD => keep_newer(&mut vds.lvd, seq, b),
                TAG_PD => {
                    let num = u16le(&b, 22);
                    let mut slot = vds.pds.remove(&num);
                    keep_newer(&mut slot, seq, b);
                    vds.pds.insert(num, slot.expect("just set"));
                }
                TAG_VDP => {
                    next = Some((u64::from(u32le(&b, 24)), (u64::from(u32le(&b, 20)) / bs).min(MAX_VDS_BLOCKS)));
                    break;
                }
                TAG_TD => break,
                _ => {}
            }
        }
        let Some((l, n)) = next else { break };
        hops += 1;
        if hops > MAX_VDS_HOPS {
            return Err(err("the volume descriptor sequence has too many continuations"));
        }
        loc = l;
        blocks = n;
    }
    Ok(vds)
}

enum RawMap {
    Physical(u16),
    Sparable { num: u16, packet: u32, size: u32, tables: Vec<u32> },
    Metadata { num: u16, file: u32, mirror: u32 },
}

fn parse_maps(lvd: &[u8]) -> Result<Vec<RawMap>, Error> {
    let table_len = u32le(lvd, 264) as usize;
    let count = u32le(lvd, 268) as usize;
    if count == 0 || count > MAX_PARTITION_MAPS || 440usize.saturating_add(table_len) > lvd.len() {
        return Err(err("the partition map table is missing or does not fit its descriptor"));
    }
    let table = &lvd[440..440 + table_len];
    let mut maps = Vec::with_capacity(count);
    let mut p = 0;
    for _ in 0..count {
        if p + 2 > table.len() {
            return Err(err("the partition map table is cut short"));
        }
        let (kind, len) = (table[p], table[p + 1] as usize);
        if len < 2 || p + len > table.len() {
            return Err(err("a partition map has an impossible length"));
        }
        let m = &table[p..p + len];
        maps.push(match (kind, len) {
            (1, 6) => RawMap::Physical(u16le(m, 4)),
            (2, 64) => match entity_ident(&m[4..36]) {
                b"*UDF Sparable Partition" => {
                    let n = m[42] as usize;
                    if n > 4 {
                        return Err(err("a sparable partition lists more than four sparing tables"));
                    }
                    RawMap::Sparable {
                        num: u16le(m, 38),
                        packet: u32::from(u16le(m, 40)),
                        size: u32le(m, 44),
                        tables: (0..n).map(|i| u32le(m, 48 + 4 * i)).collect(),
                    }
                }
                b"*UDF Metadata Partition" => {
                    RawMap::Metadata { num: u16le(m, 38), file: u32le(m, 40), mirror: u32le(m, 44) }
                }
                b"*UDF Virtual Partition" => {
                    return Err(err(
                        "it uses a virtual allocation table (VAT, written by packet-writing to CD-R or DVD-R), which this reader does not support",
                    ));
                }
                other => {
                    return Err(err(format!("unknown partition map type \"{}\"", String::from_utf8_lossy(other))));
                }
            },
            _ => return Err(err(format!("unknown partition map type {kind} of length {len}"))),
        });
        p += len;
    }
    Ok(maps)
}

struct Run {
    logical: u64,
    count: u64,
    abs: u64,
}

enum Map {
    Direct { start: u64, len: u64, packet: u64, spared: BTreeMap<u64, u64> },
    Meta { runs: Vec<Run> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dir,
    File,
    System,
    Other,
}

struct Node {
    kind: Kind,
    size: u64,
    extents: Vec<Extent>,
}

struct Fid {
    name: String,
    dir: bool,
    hidden: bool,
    part: u16,
    block: u32,
}

struct Vol<'a> {
    img: &'a Image<'a>,
    bs: u64,
    maps: Vec<Map>,
    dir_bytes: u64,
    aed_reads: std::cell::Cell<u64>,
}

impl Vol<'_> {
    fn runs(&self, part: u16, block: u32, bytes: u64, what: &str) -> Result<Vec<(u64, u64)>, Error> {
        let bs = self.bs;
        let map = self
            .maps
            .get(part as usize)
            .ok_or_else(|| err(format!("{what} refers to partition {part}, which does not exist")))?;
        let nblocks = bytes.div_ceil(bs);
        let mut out: Vec<(u64, u64)> = Vec::new();
        if nblocks == 0 {
            return Ok(out);
        }
        let first = u64::from(block);
        let mut push = |abs_block: u64, len: u64| {
            let off = abs_block * bs;
            match out.last_mut() {
                Some(last) if last.0 + last.1 == off => last.1 += len,
                _ => out.push((off, len)),
            }
        };
        match map {
            Map::Direct { start, len, packet, spared } => {
                if first + nblocks > *len {
                    return Err(err(format!(
                        "{what} (blocks {first}..{}) lies outside its partition of {len} blocks",
                        first + nblocks
                    )));
                }
                if spared.is_empty() {
                    push(start + first, bytes);
                } else {
                    let mut b = first;
                    let mut left = bytes;
                    while left > 0 {
                        let pk = b - b % packet;
                        let in_packet = (pk + packet - b).min(left.div_ceil(bs));
                        let abs = match spared.get(&pk) {
                            Some(&mapped) => mapped + (b - pk),
                            None => start + b,
                        };
                        let take = left.min(in_packet * bs);
                        push(abs, take);
                        left -= take;
                        b += in_packet;
                    }
                }
            }
            Map::Meta { runs } => {
                let mut b = first;
                let mut left = bytes;
                while left > 0 {
                    let i = runs.partition_point(|r| r.logical + r.count <= b);
                    let r = runs.get(i).filter(|r| r.logical <= b).ok_or_else(|| {
                        err(format!("{what} at metadata block {b} is not mapped by the metadata file"))
                    })?;
                    let avail = r.logical + r.count - b;
                    let take = left.min(avail * bs);
                    push(r.abs + (b - r.logical), take);
                    left -= take;
                    b += take.div_ceil(bs);
                }
            }
        }
        for &(off, len) in &out {
            self.img.check_range(off, len, FS, what)?;
        }
        Ok(out)
    }

    fn read_block(&self, part: u16, block: u32, what: &str) -> Result<(u64, Vec<u8>), Error> {
        let runs = self.runs(part, block, self.bs, what)?;
        let &[(off, len)] = runs.as_slice() else {
            return Err(err(format!("{what} at block {block} does not map to one block")));
        };
        Ok((off, self.img.read(off, len as usize, FS, what)?))
    }

    fn read_node(&self, part: u16, block: u32, path: &str) -> Result<Node, Error> {
        let what = if path.is_empty() {
            "the root directory entry".to_string()
        } else {
            format!("the file entry of \"{path}\"")
        };
        let (mut part, mut block) = (part, block);
        for _ in 0..MAX_INDIRECT_HOPS {
            let (off, b) = self.read_block(part, block, &what)?;
            let id = tag(&b, Some(block), &what)?;
            if id == TAG_IE {
                part = u16le(&b, 44);
                block = u32le(&b, 40);
                continue;
            }
            if id != TAG_FE && id != TAG_EFE {
                return Err(err(format!("{what} has tag {id}, not a file entry")));
            }
            if u16le(&b, 20) == 4096
                && let Some(next) = block.checked_add(1)
                && let Ok((_, nb)) = self.read_block(part, next, &what)
                && tag(&nb, Some(next), &what).ok() == Some(TAG_IE)
                && u32le(&nb, 36) & 0x3FFF_FFFF != 0
            {
                part = u16le(&nb, 44);
                block = u32le(&nb, 40);
                continue;
            }
            let (header, lea) = if id == TAG_FE { (176usize, 168usize) } else { (216, 208) };
            let kind = match b[27] {
                4 => Kind::Dir,
                0 | 5 | 249 => Kind::File,
                250..=252 => Kind::System,
                _ => Kind::Other,
            };
            let size = u64le(&b, 56);
            let l_ea = u32le(&b, lea) as usize;
            let l_ad = u32le(&b, lea + 4) as usize;
            let start = header.checked_add(l_ea).filter(|&s| s <= b.len());
            let end = start.and_then(|s| s.checked_add(l_ad)).filter(|&e| e <= b.len());
            let (Some(start), Some(end)) = (start, end) else {
                return Err(err(format!(
                    "{what} has extended attributes or allocation descriptors larger than its block"
                )));
            };
            let extents = if kind == Kind::Other {
                Vec::new()
            } else {
                self.collect(part, &b[start..end], u16le(&b, 34) & 7, size, off + start as u64, path)?
            };
            return Ok(Node { kind, size, extents });
        }
        Err(err(format!("{what} goes through too many indirect entries")))
    }

    fn collect(
        &self,
        part: u16,
        ads: &[u8],
        ad_type: u16,
        size: u64,
        embedded_at: u64,
        path: &str,
    ) -> Result<Vec<Extent>, Error> {
        let mut list = Vec::new();
        let ad_len = match ad_type {
            0 => 8,
            1 => 16,
            2 => 20,
            3 => {
                if size > ads.len() as u64 {
                    return Err(err(format!(
                        "\"{path}\" is {size} bytes but only {} bytes are embedded in its entry",
                        ads.len()
                    )));
                }
                push_extent(&mut list, Extent { offset: embedded_at, len: size, recorded: true });
                return Ok(list);
            }
            _ => return Err(err(format!("\"{path}\" uses unknown allocation descriptor type {ad_type}"))),
        };
        let what = format!("data of \"{path}\"");
        let mut buf: Cow<[u8]> = Cow::Borrowed(ads);
        let mut pos = 0;
        let mut total = 0u64;
        let mut hops = 0;
        let mut seen = HashSet::new();
        while total < size && pos + ad_len <= buf.len() {
            let d = &buf[pos..pos + ad_len];
            let raw = u32le(d, 0);
            let len = u64::from(raw & 0x3FFF_FFFF);
            let ext_type = raw >> 30;
            if len == 0 {
                break;
            }
            let (p, blk) = match ad_type {
                0 => (part, u32le(d, 4)),
                1 => (u16le(d, 8), u32le(d, 4)),
                _ => (u16le(d, 16), u32le(d, 12)),
            };
            let recorded_len = if ad_type == 2 { u64::from(u32le(d, 4) & 0x3FFF_FFFF).min(len) } else { len };
            if ext_type == 3 {
                hops += 1;
                if hops > MAX_AED_HOPS || !seen.insert((p, blk)) {
                    return Err(err(format!("the allocation descriptors of \"{path}\" loop or chain too far")));
                }
                self.aed_reads.set(self.aed_reads.get() + 1);
                if self.aed_reads.get() > MAX_TOTAL_AED_READS {
                    return Err(err("its files use more than a million allocation extent descriptors"));
                }
                let aed_what = format!("an allocation extent descriptor of \"{path}\"");
                let (_, b) = self.read_block(p, blk, &aed_what)?;
                if tag(&b, Some(blk), &aed_what)? != TAG_AED {
                    return Err(err(format!("{aed_what} has the wrong tag")));
                }
                let l = u32le(&b, 20) as usize;
                if l > b.len() - 24 {
                    return Err(err(format!("{aed_what} is longer than its block")));
                }
                buf = Cow::Owned(b[24..24 + l].to_vec());
                pos = 0;
                continue;
            }
            pos += ad_len;
            let need = len.min(size - total);
            total += len.min(size - total);
            if ext_type == 0 {
                let rec = need.min(recorded_len);
                for (off, n) in self.runs(p, blk, rec, &what)? {
                    push_extent(&mut list, Extent { offset: off, len: n, recorded: true });
                }
                push_extent(&mut list, Extent { offset: 0, len: need - rec, recorded: false });
            } else {
                push_extent(&mut list, Extent { offset: 0, len: need, recorded: false });
            }
            if list.len() > MAX_FILE_EXTENTS {
                return Err(err(format!("\"{path}\" is split into too many extents")));
            }
        }
        trim_extents(FS, path, list, size)
    }

    fn read_dir(&mut self, node: &Node, path: &str) -> Result<Vec<Fid>, Error> {
        let shown = format!("/{path}");
        if node.size > MAX_DIR_BYTES {
            return Err(err(format!("directory \"{shown}\" is {} bytes long, more than allowed", node.size)));
        }
        self.dir_bytes += node.size;
        if self.dir_bytes > MAX_TOTAL_DIR_BYTES {
            return Err(err("its directories add up to more than 1 GiB"));
        }
        let data = self.img.read_extents(&node.extents, node.size, FS, "a directory")?;
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < data.len() {
            let f = &data[pos..];
            if f.len() < 38 {
                return Err(err(format!("a directory record in \"{shown}\" is cut short")));
            }
            let l_fi = f[19] as usize;
            let l_iu = u16le(f, 36) as usize;
            let raw_len = 38 + l_iu + l_fi;
            if raw_len > f.len() {
                return Err(err(format!("a directory record in \"{shown}\" runs past the end of the directory")));
            }
            let rec_len = ((raw_len + 3) & !3).min(f.len());
            let what = format!("a directory record in \"{shown}\"");
            if tag(&f[..rec_len], None, &what)? != TAG_FID {
                return Err(err(format!("{what} has the wrong tag")));
            }
            pos += rec_len;
            let chars = f[18];
            if chars & 0x1C != 0 {
                continue;
            }
            let name = cs0(&f[38 + l_iu..raw_len], false)?;
            if u32le(f, 20) & 0x3FFF_FFFF == 0 {
                return Err(err(format!("entry \"{name}\" in \"{shown}\" points to no file entry")));
            }
            out.push(Fid {
                name,
                dir: chars & 0x02 != 0,
                hidden: chars & 0x01 != 0,
                part: u16le(f, 28),
                block: u32le(f, 24),
            });
        }
        Ok(out)
    }

    fn walk(&mut self, root: (u16, u32), b: &mut Builder) -> Result<(), Error> {
        let node = self.read_node(root.0, root.1, "")?;
        if node.kind != Kind::Dir {
            return Err(err("the root directory entry is not a directory"));
        }
        let mut visited = HashSet::from([root]);
        let mut stack = vec![(String::new(), node, 0usize)];
        while let Some((path, node, depth)) = stack.pop() {
            for fid in self.read_dir(&node, &path)? {
                if path.is_empty() && fid.hidden && !fid.dir && fid.name == "Non-Allocatable Space" {
                    b.skip()?;
                    continue;
                }
                let child = b.child_path(&path, &fid.name)?;
                let n = self.read_node(fid.part, fid.block, &child)?;
                match (fid.dir, n.kind) {
                    (true, Kind::Dir) => {
                        if depth + 1 > MAX_DEPTH {
                            return Err(err(format!("directories are nested more than {MAX_DEPTH} levels deep")));
                        }
                        if !visited.insert((fid.part, fid.block)) {
                            return Err(err(format!("directory \"{child}\" loops back to a directory seen before")));
                        }
                        b.add_dir(child.clone())?;
                        stack.push((child, n, depth + 1));
                    }
                    (false, Kind::File) => b.add_file(child, n.size, n.extents)?,
                    (false, Kind::Other | Kind::System) => b.skip()?,
                    _ => {
                        return Err(err(format!(
                            "\"{child}\" is listed as a {} but its file entry disagrees",
                            if fid.dir { "directory" } else { "file" }
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

fn partition(vds: &Vds, num: u16) -> Result<(u64, u64), Error> {
    let (_, pd) = vds.pds.get(&num).ok_or_else(|| err(format!("partition {num} has no partition descriptor")))?;
    Ok((u64::from(u32le(pd, 188)), u64::from(u32le(pd, 192))))
}

fn sparing_table(img: &Image, bs: u64, size: u32, tables: &[u32]) -> Result<BTreeMap<u64, u64>, Error> {
    if tables.is_empty() {
        return Ok(BTreeMap::new());
    }
    let len = (u64::from(size).max(56)).div_ceil(bs) * bs;
    if len > 1 << 20 {
        return Err(err("the sparing table is larger than 1 MiB"));
    }
    for &loc in tables {
        let Some(b) = img.try_read(u64::from(loc) * bs, len as usize) else { continue };
        if tag(&b, Some(loc), "a sparing table").ok() != Some(0) || entity_ident(&b[16..48]) != b"*UDF Sparing Table" {
            continue;
        }
        let n = u16le(&b, 48) as usize;
        if 56 + 8 * n > b.len() {
            continue;
        }
        let mut map = BTreeMap::new();
        for i in 0..n {
            let orig = u32le(&b, 56 + 8 * i);
            if orig < 0xFFFF_FFF0 {
                map.insert(u64::from(orig), u64::from(u32le(&b, 60 + 8 * i)));
            }
        }
        return Ok(map);
    }
    Err(err("none of its sparing tables can be read"))
}

fn metadata_runs(vol: &Vol, phys: u16, file: u32) -> Result<Vec<Run>, Error> {
    let node = vol.read_node(phys, file, "(metadata file)")?;
    if node.kind != Kind::File && node.kind != Kind::System {
        return Err(err("the metadata file entry is not a file"));
    }
    let mut runs = Vec::new();
    let mut logical = 0u64;
    let last = node.extents.len().saturating_sub(1);
    for (i, e) in node.extents.iter().enumerate() {
        if (i < last && e.len % vol.bs != 0) || (e.recorded && e.offset % vol.bs != 0) {
            return Err(err("the metadata file has an extent that is not made of whole blocks"));
        }
        let count = e.len.div_ceil(vol.bs);
        if e.recorded {
            runs.push(Run { logical, count, abs: e.offset / vol.bs });
        }
        logical += count;
    }
    Ok(runs)
}

fn build_maps(img: &Image, bs: u64, vds: &Vds, raw: &[RawMap]) -> Result<Vec<Map>, Error> {
    let mut maps = Vec::with_capacity(raw.len());
    for m in raw {
        maps.push(match m {
            RawMap::Physical(num) => {
                let (start, len) = partition(vds, *num)?;
                Map::Direct { start, len, packet: 1, spared: BTreeMap::new() }
            }
            RawMap::Sparable { num, packet, size, tables } => {
                let (start, len) = partition(vds, *num)?;
                if *packet == 0 {
                    return Err(err("a sparable partition has a packet length of zero"));
                }
                Map::Direct { start, len, packet: u64::from(*packet), spared: sparing_table(img, bs, *size, tables)? }
            }
            RawMap::Metadata { .. } => Map::Meta { runs: Vec::new() },
        });
    }
    let mut vol = Vol { img, bs, maps, dir_bytes: 0, aed_reads: Default::default() };
    for (i, m) in raw.iter().enumerate() {
        let RawMap::Metadata { num, file, mirror } = m else { continue };
        let phys = raw
            .iter()
            .position(|r| matches!(r, RawMap::Physical(n) | RawMap::Sparable { num: n, .. } if n == num))
            .ok_or_else(|| err(format!("the metadata partition refers to partition {num}, which has no map")))?;
        let phys = phys as u16;
        let runs = match metadata_runs(&vol, phys, *file) {
            Ok(r) => r,
            Err(first) => metadata_runs(&vol, phys, *mirror).map_err(|_| first)?,
        };
        vol.maps[i] = Map::Meta { runs };
    }
    Ok(vol.maps)
}

fn long_ad(b: &[u8]) -> (u16, u32) {
    (u16le(b, 8), u32le(b, 4))
}

pub(super) fn read(img: &Image) -> Result<Option<IsoTree>, Error> {
    let Some(anchor) = find_anchor(img) else {
        if announces_udf(img) {
            return Err(err("the image announces UDF but has no anchor volume descriptor"));
        }
        return Ok(None);
    };
    let bs = anchor.bs;
    let complete = |v: &Vds| v.lvd.is_some() && !v.pds.is_empty();
    let vds = match read_vds(img, bs, anchor.main) {
        Ok(v) if complete(&v) => v,
        _ => read_vds(img, bs, anchor.reserve)
            .ok()
            .filter(complete)
            .ok_or_else(|| err("neither volume descriptor sequence holds a logical volume and a partition"))?,
    };
    let (_, lvd) = vds.lvd.as_ref().expect("checked");
    let lbs = u64::from(u32le(lvd, 212));
    if lbs != bs {
        return Err(err(format!("its logical block size {lbs} differs from its sector size {bs}")));
    }
    let raw = parse_maps(lvd)?;
    let maps = build_maps(img, bs, &vds, &raw)?;
    let mut vol = Vol { img, bs, maps, dir_bytes: 0, aed_reads: Default::default() };
    let (fsd_part, fsd_block) = long_ad(&lvd[248..264]);
    let (_, fsd) = vol.read_block(fsd_part, fsd_block, "the file set descriptor")?;
    if tag(&fsd, Some(fsd_block), "the file set descriptor")? != TAG_FSD {
        return Err(err("the file set descriptor has the wrong tag"));
    }
    let mut label = dstring(&lvd[84..212]);
    if label.is_empty()
        && let Some((_, pvd)) = &vds.pvd
    {
        label = dstring(&pvd[24..56]);
    }
    let mut builder = Builder::new(FS);
    vol.walk(long_ad(&fsd[400..416]), &mut builder)?;
    builder.finish(FsKind::Udf, label).map(Some)
}
