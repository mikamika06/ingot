#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;

pub const BS: u64 = 2048;
const PART_START: u64 = 272;

#[derive(Clone, Debug)]
pub enum Data {
    Bytes(Vec<u8>),
    Sparse { len: u64, marks: Vec<(u64, Vec<u8>)> },
}

impl Data {
    pub fn len(&self) -> u64 {
        match self {
            Data::Bytes(b) => b.len() as u64,
            Data::Sparse { len, .. } => *len,
        }
    }

    pub fn read(&self, off: u64, out: &mut [u8]) {
        match self {
            Data::Bytes(b) => {
                let s = off as usize;
                out.copy_from_slice(&b[s..s + out.len()]);
            }
            Data::Sparse { marks, .. } => {
                out.fill(0);
                let end = off + out.len() as u64;
                for (at, bytes) in marks {
                    let m_end = at + bytes.len() as u64;
                    if *at < end && m_end > off {
                        let from = (*at).max(off);
                        let to = m_end.min(end);
                        out[(from - off) as usize..(to - off) as usize]
                            .copy_from_slice(&bytes[(from - at) as usize..(to - at) as usize]);
                    }
                }
            }
        }
    }

    pub fn is_zero(&self, off: u64, len: u64) -> bool {
        match self {
            Data::Bytes(b) => b[off as usize..(off + len) as usize].iter().all(|&c| c == 0),
            Data::Sparse { marks, .. } => {
                !marks.iter().any(|(at, bytes)| *at < off + len && at + bytes.len() as u64 > off)
            }
        }
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut v = vec![0u8; self.len() as usize];
        self.read(0, &mut v);
        v
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    pub data: Option<Data>,
}

impl Item {
    pub fn dir(path: &str) -> Item {
        Item { path: path.to_string(), data: None }
    }

    pub fn file(path: &str, bytes: Vec<u8>) -> Item {
        Item { path: path.to_string(), data: Some(Data::Bytes(bytes)) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ad {
    Short,
    Long,
    Ext,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hostile {
    None,
    DirCycle,
    AedLoop,
    HugeDir,
    DotDotName,
    SlashName,
    DuplicateName,
    DataPastPartition,
    TypeMismatch,
}

#[derive(Clone, Debug)]
pub struct UdfOpts {
    pub rev: u16,
    pub efe: bool,
    pub ad: Ad,
    pub metadata: bool,
    pub embed_max: usize,
    pub extent_blocks: u64,
    pub gap: u64,
    pub max_ads_in_entry: usize,
    pub ads_per_aed: usize,
    pub zero_unrecorded: bool,
    pub force16: bool,
    pub anchor_256: bool,
    pub strategy4096: bool,
    pub meta_single_run: bool,
    pub label: String,
    pub hostile: Hostile,
}

impl Default for UdfOpts {
    fn default() -> Self {
        UdfOpts {
            rev: 0x0102,
            efe: false,
            ad: Ad::Short,
            metadata: false,
            embed_max: 0,
            extent_blocks: 1 << 19,
            gap: 0,
            max_ads_in_entry: usize::MAX,
            ads_per_aed: 8,
            zero_unrecorded: false,
            force16: false,
            anchor_256: true,
            strategy4096: false,
            meta_single_run: false,
            label: "INGOT_TEST".into(),
            hostile: Hostile::None,
        }
    }
}

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

pub fn finish_tag(b: &mut [u8], ident: u16, version: u16, loc: u32, crc_len: usize) {
    put16(b, 0, ident);
    put16(b, 2, version);
    put16(b, 6, 1);
    put16(b, 10, crc_len as u16);
    let crc = crc16(&b[16..16 + crc_len]);
    put16(b, 8, crc);
    put32(b, 12, loc);
    resum(b);
}

pub fn resum(b: &mut [u8]) {
    let sum = b[..16].iter().enumerate().filter(|&(i, _)| i != 4).fold(0u8, |a, (_, &x)| a.wrapping_add(x));
    b[4] = sum;
}

pub fn resign(b: &mut [u8]) {
    let crc_len = u16::from_le_bytes([b[10], b[11]]) as usize;
    if crc_len > 0 && 16 + crc_len <= b.len() {
        let crc = crc16(&b[16..16 + crc_len]);
        put16(b, 8, crc);
    }
    resum(b);
}

pub fn cs0(name: &str, force16: bool) -> Vec<u8> {
    if !force16 && name.chars().all(|c| (c as u32) < 256) {
        let mut v = vec![8u8];
        v.extend(name.chars().map(|c| c as u32 as u8));
        v
    } else {
        let mut v = vec![16u8];
        for u in name.encode_utf16() {
            v.extend_from_slice(&u.to_be_bytes());
        }
        v
    }
}

fn dstring(b: &mut [u8], s: &str, force16: bool) {
    let enc = cs0(s, force16);
    let n = enc.len().min(b.len() - 1);
    b[..n].copy_from_slice(&enc[..n]);
    let last = b.len() - 1;
    b[last] = n as u8;
}

fn regid(b: &mut [u8], ident: &str, suffix_rev: Option<u16>) {
    b[0] = 0;
    b[1..1 + ident.len()].copy_from_slice(ident.as_bytes());
    if let Some(rev) = suffix_rev {
        put16(b, 24, rev);
    }
}

fn charspec(b: &mut [u8]) {
    b[0] = 0;
    b[1..24].copy_from_slice(b"OSTA Compressed Unicode");
}

enum Node {
    Dir(BTreeMap<String, Node>),
    File(Data),
}

fn tree(items: &[Item]) -> BTreeMap<String, Node> {
    let mut root = BTreeMap::new();
    for it in items {
        let parts: Vec<&str> = it.path.split('/').collect();
        let mut cur = &mut root;
        for (i, p) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            if last {
                match &it.data {
                    None => {
                        cur.entry(p.to_string()).or_insert_with(|| Node::Dir(BTreeMap::new()));
                    }
                    Some(d) => {
                        cur.insert(p.to_string(), Node::File(d.clone()));
                    }
                }
            } else {
                let e = cur.entry(p.to_string()).or_insert_with(|| Node::Dir(BTreeMap::new()));
                cur = match e {
                    Node::Dir(m) => m,
                    Node::File(_) => panic!("file used as directory"),
                };
            }
        }
    }
    root
}

#[derive(Clone, Copy)]
struct Loc {
    part: u16,
    block: u32,
}

enum Piece {
    Rec { loc: Loc, len: u64 },
    Unrec { len: u64, allocated: Option<Loc> },
}

struct Gen {
    o: UdfOpts,
    blocks: BTreeMap<(u16, u32), Vec<u8>>,
    data: Vec<(Loc, Data, u64, u64)>,
    next: [u64; 2],
    unique: u64,
    root: Loc,
    extra: u64,
}

impl Gen {
    fn version(&self) -> u16 {
        if self.o.rev >= 0x0200 { 3 } else { 2 }
    }

    fn icb_part(&self) -> u16 {
        if self.o.metadata { 1 } else { 0 }
    }

    fn data_part(&self) -> u16 {
        if self.o.ad == Ad::Short { self.icb_part() } else { 0 }
    }

    fn alloc(&mut self, part: u16, n: u64) -> Loc {
        let b = self.next[part as usize];
        self.next[part as usize] += n;
        Loc { part, block: b as u32 }
    }

    fn encode_ad(&self, kind: Ad, len: u64, ty: u32, loc: Loc, recorded_len: u64) -> Vec<u8> {
        let raw = (len as u32) | (ty << 30);
        match kind {
            Ad::Short => {
                let mut v = vec![0u8; 8];
                put32(&mut v, 0, raw);
                put32(&mut v, 4, loc.block);
                v
            }
            Ad::Long => {
                let mut v = vec![0u8; 16];
                put32(&mut v, 0, raw);
                put32(&mut v, 4, loc.block);
                put16(&mut v, 8, loc.part);
                v
            }
            Ad::Ext => {
                let mut v = vec![0u8; 20];
                put32(&mut v, 0, raw);
                put32(&mut v, 4, recorded_len as u32);
                put32(&mut v, 8, len as u32);
                put32(&mut v, 12, loc.block);
                put16(&mut v, 16, loc.part);
                v
            }
        }
    }

    fn pieces(&mut self, data: &Data, part: u16) -> Vec<Piece> {
        let len = data.len();
        let mut out = Vec::new();
        let mut off = 0u64;
        let max = self.o.extent_blocks * BS;
        let mut i = 0;
        while off < len {
            let n = (len - off).min(max);
            let blocks = n.div_ceil(BS);
            if self.o.zero_unrecorded && n.is_multiple_of(BS) && data.is_zero(off, n) {
                let allocated = (i % 2 == 1).then(|| self.alloc(part, blocks));
                out.push(Piece::Unrec { len: n, allocated });
            } else {
                let loc = self.alloc(part, blocks);
                self.data.push((loc, data.clone(), off, n));
                out.push(Piece::Rec { loc, len: n });
            }
            if self.o.gap > 0 {
                self.alloc(part, self.o.gap);
            }
            off += n;
            i += 1;
        }
        out
    }

    fn entry(&mut self, at: Loc, file_type: u8, data: &Data, link_count: u16) {
        let o = self.o.clone();
        let header = if o.efe { 216 } else { 176 };
        let extra = std::mem::take(&mut self.extra);
        let size = data.len() + extra;
        let (ad_flags, ad_bytes, recorded_blocks) =
            if extra == 0 && size as usize <= o.embed_max && header + size as usize <= BS as usize {
                (3u16, data.to_vec(), 0u64)
            } else {
                let part = self.data_part();
                let pieces = if o.hostile == Hostile::DataPastPartition && file_type == 5 {
                    vec![Piece::Rec { loc: Loc { part, block: 0x00F0_0000 }, len: size }]
                } else {
                    self.pieces(data, part)
                };
                let mut ads: Vec<Vec<u8>> = Vec::new();
                let mut rec_blocks = 0;
                for p in &pieces {
                    match p {
                        Piece::Rec { loc, len } => {
                            rec_blocks += len.div_ceil(BS);
                            ads.push(self.encode_ad(o.ad, *len, 0, *loc, *len));
                        }
                        Piece::Unrec { len, allocated } => {
                            let (ty, loc) = match allocated {
                                Some(l) => (1, *l),
                                None => (2, Loc { part, block: 0 }),
                            };
                            ads.push(self.encode_ad(o.ad, *len, ty, loc, 0));
                        }
                    }
                }
                if extra > 0 {
                    ads.push(self.encode_ad(o.ad, extra, 2, Loc { part, block: 0 }, 0));
                }
                let ad_flag = match o.ad {
                    Ad::Short => 0,
                    Ad::Long => 1,
                    Ad::Ext => 2,
                };
                (ad_flag, self.chain_ads(ads, at), rec_blocks)
            };
        let mut b = vec![0u8; BS as usize];
        put16(&mut b, 20, if o.strategy4096 { 4096 } else { 4 });
        put16(&mut b, 24, 1);
        b[27] = file_type;
        put16(&mut b, 34, ad_flags);
        put32(&mut b, 36, u32::MAX);
        put32(&mut b, 40, u32::MAX);
        put32(&mut b, 44, 0x1CE7);
        put16(&mut b, 48, link_count);
        put64(&mut b, 56, size);
        self.unique += 1;
        if o.efe {
            put64(&mut b, 64, size);
            put64(&mut b, 72, recorded_blocks);
            put32(&mut b, 128, 1);
            regid(&mut b[168..200], "*ingot test", None);
            put64(&mut b, 200, self.unique);
            put32(&mut b, 208, 0);
            put32(&mut b, 212, ad_bytes.len() as u32);
        } else {
            put64(&mut b, 64, recorded_blocks);
            put32(&mut b, 108, 1);
            regid(&mut b[128..160], "*ingot test", None);
            put64(&mut b, 160, self.unique);
            put32(&mut b, 168, 0);
            put32(&mut b, 172, ad_bytes.len() as u32);
        }
        b[header..header + ad_bytes.len()].copy_from_slice(&ad_bytes);
        let ident = if o.efe { 266 } else { 261 };
        finish_tag(&mut b, ident, self.version(), at.block, header + ad_bytes.len() - 16);
        self.blocks.insert((at.part, at.block), b);
    }

    fn chain_ads(&mut self, ads: Vec<Vec<u8>>, at: Loc) -> Vec<u8> {
        let o = self.o.clone();
        let header = if o.efe { 216 } else { 176 };
        let ad_size = ads.first().map(|a| a.len()).unwrap_or(8);
        let room = (BS as usize - header) / ad_size;
        let in_entry = o.max_ads_in_entry.min(room).max(2);
        let part = self.icb_part();
        if o.hostile == Hostile::AedLoop && ads.len() >= 2 {
            let aed = self.alloc(part, 1);
            let mut first = ads[0].clone();
            first.extend(self.encode_ad(o.ad, BS, 3, aed, 0));
            let body = self.encode_ad(o.ad, BS, 3, aed, 0);
            self.write_aed(aed, at.block, &body);
            return first;
        }
        if ads.len() <= in_entry {
            return ads.concat();
        }
        let mut first: Vec<u8> = ads[..in_entry - 1].concat();
        let mut rest: Vec<Vec<u8>> = ads[in_entry - 1..].to_vec();
        let mut aed = self.alloc(part, 1);
        first.extend(self.encode_ad(o.ad, BS, 3, aed, 0));
        let mut prev = at.block;
        let per = o.ads_per_aed.max(2);
        loop {
            let more = rest.len() > per;
            let take = if more { per - 1 } else { rest.len() };
            let mut body: Vec<u8> = rest[..take].concat();
            rest.drain(..take);
            let next = more.then(|| self.alloc(part, 1));
            if let Some(n) = next {
                body.extend(self.encode_ad(o.ad, BS, 3, n, 0));
            }
            self.write_aed(aed, prev, &body);
            match next {
                Some(n) => {
                    prev = aed.block;
                    aed = n;
                }
                None => break,
            }
        }
        first
    }

    fn write_aed(&mut self, at: Loc, prev: u32, body: &[u8]) {
        let mut b = vec![0u8; BS as usize];
        put32(&mut b, 16, prev);
        put32(&mut b, 20, body.len() as u32);
        b[24..24 + body.len()].copy_from_slice(body);
        finish_tag(&mut b, 258, self.version(), at.block, 8 + body.len());
        self.blocks.insert((at.part, at.block), b);
    }

    fn indirect(&mut self, at: Loc, target: Loc) {
        let mut b = vec![0u8; BS as usize];
        put16(&mut b, 20, 4096);
        put16(&mut b, 24, 2);
        put32(&mut b, 36, BS as u32);
        put32(&mut b, 40, target.block);
        put16(&mut b, 44, target.part);
        finish_tag(&mut b, 259, self.version(), at.block, 52 - 16);
        self.blocks.insert((at.part, at.block), b);
    }

    fn fid(&self, name: Option<&str>, chars: u8, icb: Loc) -> Vec<u8> {
        let fi = name.map(|n| cs0(n, self.o.force16)).unwrap_or_default();
        assert!(fi.len() <= 255, "name too long for a FID");
        let raw = 38 + fi.len();
        let total = (raw + 3) & !3;
        let mut b = vec![0u8; total];
        put16(&mut b, 16, 1);
        b[18] = chars;
        b[19] = fi.len() as u8;
        put32(&mut b, 20, BS as u32);
        put32(&mut b, 24, icb.block);
        put16(&mut b, 28, icb.part);
        b[38..38 + fi.len()].copy_from_slice(&fi);
        finish_tag(&mut b, 257, self.version(), 0, total - 16);
        b
    }

    fn emit_dir(&mut self, entries: &BTreeMap<String, Node>, me: Loc, parent: Loc, depth: usize) {
        let mut stream = self.fid(None, 0x0A, parent);
        let mut subdirs = 0u16;
        let mut first_dir = true;
        for (name, node) in entries {
            let icb = self.alloc(self.icb_part(), if self.o.strategy4096 { 2 } else { 1 });
            match node {
                Node::Dir(children) => {
                    subdirs += 1;
                    self.emit_dir(children, icb, me, depth + 1);
                    stream.extend(self.fid(Some(name), 0x02, icb));
                    if first_dir && depth >= 1 && self.o.hostile == Hostile::DirCycle {
                        stream.extend(self.fid(Some("cycle"), 0x02, self.root));
                    }
                    first_dir = false;
                }
                Node::File(data) => {
                    if self.o.strategy4096 {
                        let real = self.alloc(self.icb_part(), 2);
                        self.entry(real, 5, data, 1);
                        self.entry(icb, 5, &Data::Bytes(Vec::new()), 1);
                        self.indirect(Loc { part: icb.part, block: icb.block + 1 }, real);
                    } else {
                        self.entry(icb, 5, data, 1);
                    }
                    let shown = match self.o.hostile {
                        Hostile::DotDotName if depth == 0 => "..",
                        Hostile::SlashName if depth == 0 => "a/b",
                        _ => name.as_str(),
                    };
                    let chars = if self.o.hostile == Hostile::TypeMismatch && depth == 0 { 0x02 } else { 0 };
                    stream.extend(self.fid(Some(shown), chars, icb));
                    if self.o.hostile == Hostile::DuplicateName && depth == 0 {
                        stream.extend(self.fid(Some(name), 0, icb));
                    }
                }
            }
        }
        let data = Data::Bytes(stream);
        if self.o.hostile == Hostile::HugeDir && depth == 1 {
            self.extra = 200 << 20;
        }
        self.entry(me, 4, &data, 1 + subdirs);
    }
}

pub fn build_udf(path: &Path, items: &[Item], o: &UdfOpts) {
    assert!(!o.metadata || o.rev >= 0x0250);
    let root_tree = tree(items);
    let mut g = Gen {
        o: o.clone(),
        blocks: BTreeMap::new(),
        data: Vec::new(),
        next: [if o.metadata { 2 } else { 0 }, 0],
        unique: 16,
        root: Loc { part: 0, block: 0 },
        extra: 0,
    };
    let icb_part = g.icb_part();
    let fsd = g.alloc(icb_part, 1);
    let root = g.alloc(icb_part, if o.strategy4096 { 2 } else { 1 });
    g.root = root;
    g.emit_dir(&root_tree, root, root, 0);
    let version = g.version();

    let mut b = vec![0u8; BS as usize];
    charspec(&mut b[48..112]);
    dstring(&mut b[112..240], &o.label, o.force16);
    charspec(&mut b[240..304]);
    dstring(&mut b[304..336], "INGOT_FILESET", o.force16);
    put32(&mut b, 400, BS as u32);
    put32(&mut b, 404, root.block);
    put16(&mut b, 408, root.part);
    regid(&mut b[416..448], "*OSTA UDF Compliant", Some(o.rev));
    put16(&mut b, 28, 3);
    put16(&mut b, 30, 3);
    put32(&mut b, 32, 1);
    put32(&mut b, 36, 1);
    finish_tag(&mut b, 256, version, fsd.block, 512 - 16);
    g.blocks.insert((fsd.part, fsd.block), b);

    let meta_blocks = g.next[1];
    let mut runs: Vec<(u64, u64, u64)> = Vec::new();
    let mut mirror_start = 0;
    if o.metadata && o.meta_single_run {
        let a = g.alloc(0, meta_blocks.max(1));
        runs.push((0, meta_blocks, u64::from(a.block)));
        mirror_start = u64::from(g.alloc(0, meta_blocks.max(1)).block);
    } else if o.metadata {
        let first = meta_blocks / 2;
        let a = g.alloc(0, first.max(1));
        g.alloc(0, 3);
        let bb = g.alloc(0, (meta_blocks - first).max(1));
        runs.push((0, first, u64::from(a.block)));
        runs.push((first, meta_blocks - first, u64::from(bb.block)));
        mirror_start = u64::from(g.alloc(0, meta_blocks.max(1)).block);
    }
    let part_len = g.next[0].max(1);

    let meta_abs = |lb: u64| -> u64 {
        for &(l, c, p) in &runs {
            if lb >= l && lb < l + c {
                return PART_START + p + (lb - l);
            }
        }
        panic!("metadata block {lb} not mapped");
    };
    let abs = |part: u16, block: u64| -> u64 { if part == 0 { PART_START + block } else { meta_abs(block) } };

    let total_blocks = PART_START + part_len + 1;
    let f = OpenOptions::new().create(true).truncate(true).write(true).read(true).open(path).unwrap();
    f.set_len(total_blocks * BS).unwrap();
    let w = |f: &File, block: u64, bytes: &[u8]| f.write_all_at(bytes, block * BS).unwrap();

    if o.metadata {
        for (kind, mstart, mruns) in [
            (250u8, 0u32, runs.iter().map(|&(_, c, p)| (c, p)).collect::<Vec<_>>()),
            (251u8, 1u32, vec![(meta_blocks, mirror_start)]),
        ] {
            let header = if o.efe { 216 } else { 176 };
            let mut b = vec![0u8; BS as usize];
            let mut ads = Vec::new();
            for (c, p) in &mruns {
                if *c == 0 {
                    continue;
                }
                let mut ad = vec![0u8; 8];
                put32(&mut ad, 0, (c * BS) as u32);
                put32(&mut ad, 4, *p as u32);
                ads.extend(ad);
            }
            put16(&mut b, 20, 4);
            put16(&mut b, 24, 1);
            b[27] = kind;
            put16(&mut b, 34, 0);
            put16(&mut b, 48, 1);
            put64(&mut b, 56, meta_blocks * BS);
            if o.efe {
                put64(&mut b, 64, meta_blocks * BS);
                put64(&mut b, 72, meta_blocks);
                put32(&mut b, 212, ads.len() as u32);
            } else {
                put64(&mut b, 64, meta_blocks);
                put32(&mut b, 172, ads.len() as u32);
            }
            b[header..header + ads.len()].copy_from_slice(&ads);
            finish_tag(&mut b, if o.efe { 266 } else { 261 }, version, mstart, header + ads.len() - 16);
            w(&f, PART_START + u64::from(mstart), &b);
        }
    }

    for ((part, block), bytes) in &g.blocks {
        w(&f, abs(*part, u64::from(*block)), bytes);
        if *part == 1 {
            w(&f, PART_START + mirror_start + u64::from(*block), bytes);
        }
    }
    let mut buf = vec![0u8; 1 << 20];
    for (loc, data, off, n) in &g.data {
        let mut done = 0u64;
        while done < *n {
            let chunk = (n - done).min(buf.len() as u64);
            let blk = u64::from(loc.block) + done / BS;
            if !data.is_zero(off + done, chunk) {
                let slice = &mut buf[..chunk as usize];
                data.read(off + done, slice);
                if loc.part == 0 {
                    f.write_all_at(slice, abs(0, blk) * BS).unwrap();
                } else {
                    for (i, c) in slice.chunks(BS as usize).enumerate() {
                        f.write_all_at(c, abs(1, blk + i as u64) * BS).unwrap();
                    }
                }
            }
            done += chunk;
        }
    }

    for (blk, id) in [(16u64, b"BEA01"), (17, if o.rev >= 0x0200 { b"NSR03" } else { b"NSR02" }), (18, b"TEA01")] {
        let mut b = vec![0u8; BS as usize];
        b[1..6].copy_from_slice(id);
        b[6] = 1;
        w(&f, blk, &b);
    }

    let maps_len;
    let maps = {
        let mut m = vec![1u8, 6, 1, 0, 0, 0];
        if o.metadata {
            let mut mm = vec![0u8; 64];
            mm[0] = 2;
            mm[1] = 64;
            regid(&mut mm[4..36], "*UDF Metadata Partition", Some(o.rev));
            put16(&mut mm, 36, 1);
            put16(&mut mm, 38, 0);
            put32(&mut mm, 40, 0);
            put32(&mut mm, 44, 1);
            put32(&mut mm, 48, u32::MAX);
            put32(&mut mm, 52, 32);
            put16(&mut mm, 56, 1);
            m.extend(mm);
        }
        maps_len = m.len();
        m
    };
    for (start, seq) in [(32u64, 0u32), (48, 0)] {
        let mut pvd = vec![0u8; BS as usize];
        put32(&mut pvd, 16, seq + 1);
        dstring(&mut pvd[24..56], &o.label, o.force16);
        put16(&mut pvd, 56, 1);
        put16(&mut pvd, 58, 1);
        put16(&mut pvd, 60, 2);
        put16(&mut pvd, 62, 2);
        put32(&mut pvd, 64, 1);
        put32(&mut pvd, 68, 1);
        dstring(&mut pvd[72..200], "0123456789ABCDEFingot", false);
        charspec(&mut pvd[200..264]);
        charspec(&mut pvd[264..328]);
        regid(&mut pvd[388..420], "*ingot test", None);
        finish_tag(&mut pvd, 1, version, start as u32, 512 - 16);
        w(&f, start, &pvd);

        let mut pd = vec![0u8; BS as usize];
        put32(&mut pd, 16, seq + 2);
        put16(&mut pd, 20, 1);
        put16(&mut pd, 22, 0);
        regid(&mut pd[24..56], if o.rev >= 0x0200 { "+NSR03" } else { "+NSR02" }, None);
        put32(&mut pd, 184, 1);
        put32(&mut pd, 188, PART_START as u32);
        put32(&mut pd, 192, part_len as u32);
        regid(&mut pd[196..228], "*ingot test", None);
        finish_tag(&mut pd, 5, version, start as u32 + 1, 512 - 16);
        w(&f, start + 1, &pd);

        let mut lvd = vec![0u8; BS as usize];
        put32(&mut lvd, 16, seq + 3);
        charspec(&mut lvd[20..84]);
        dstring(&mut lvd[84..212], &o.label, o.force16);
        put32(&mut lvd, 212, BS as u32);
        regid(&mut lvd[216..248], "*OSTA UDF Compliant", Some(o.rev));
        put32(&mut lvd, 248, BS as u32);
        put32(&mut lvd, 252, fsd.block);
        put16(&mut lvd, 256, fsd.part);
        put32(&mut lvd, 264, maps_len as u32);
        put32(&mut lvd, 268, if o.metadata { 2 } else { 1 });
        regid(&mut lvd[272..304], "*ingot test", None);
        lvd[440..440 + maps_len].copy_from_slice(&maps);
        finish_tag(&mut lvd, 6, version, start as u32 + 2, 440 + maps_len - 16);
        w(&f, start + 2, &lvd);

        let mut usd = vec![0u8; BS as usize];
        put32(&mut usd, 16, seq + 4);
        finish_tag(&mut usd, 7, version, start as u32 + 3, 8);
        w(&f, start + 3, &usd);

        let mut td = vec![0u8; BS as usize];
        finish_tag(&mut td, 8, version, start as u32 + 4, 512 - 16);
        w(&f, start + 4, &td);
    }

    let last = total_blocks - 1;
    let mut anchors = vec![last];
    if o.anchor_256 {
        anchors.push(256);
    }
    for at in anchors {
        let mut a = vec![0u8; BS as usize];
        put32(&mut a, 16, (5 * BS) as u32);
        put32(&mut a, 20, 32);
        put32(&mut a, 24, (5 * BS) as u32);
        put32(&mut a, 28, 48);
        finish_tag(&mut a, 2, version, at as u32, 512 - 16);
        w(&f, at, &a);
    }
}

fn both16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    b[o + 2..o + 4].copy_from_slice(&v.to_be_bytes());
}

fn both32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    b[o + 4..o + 8].copy_from_slice(&v.to_be_bytes());
}

fn dir_record(name: &[u8], lba: u32, len: u32, flags: u8) -> Vec<u8> {
    let mut l = 33 + name.len();
    if l % 2 == 1 {
        l += 1;
    }
    let mut r = vec![0u8; l];
    r[0] = l as u8;
    both32(&mut r, 2, lba);
    both32(&mut r, 10, len);
    r[25] = flags;
    both16(&mut r, 28, 1);
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsoHostile {
    None,
    DirLoop,
    UnfinishedMultiExtent,
    RecordCrossesSector,
}

pub fn build_iso9660_multi(path: &Path, name: &str, data: &Data, extent_max: u64, hostile: IsoHostile) {
    let len = data.len();
    let mut pieces = Vec::new();
    let mut off = 0;
    while off < len || pieces.is_empty() {
        let n = (len - off).min(extent_max);
        pieces.push((off, n));
        off += n;
        if len == 0 {
            break;
        }
    }
    let root_lba = 20u32;
    let mut next = 21u64;
    let mut recs = vec![dir_record(&[0], root_lba, BS as u32, 2), dir_record(&[1], root_lba, BS as u32, 2)];
    let mut writes = Vec::new();
    let count = pieces.len();
    for (i, (off, n)) in pieces.iter().enumerate() {
        let lba = next;
        next += n.div_ceil(BS) + 1;
        let last = i + 1 == count;
        let flags = if last && hostile != IsoHostile::UnfinishedMultiExtent { 0 } else { 0x80 };
        let fname = format!("{name};1");
        recs.push(dir_record(fname.as_bytes(), lba as u32, *n as u32, flags));
        writes.push((lba, *off, *n));
    }
    if hostile == IsoHostile::DirLoop {
        recs.push(dir_record(b"LOOP", root_lba, BS as u32, 2));
    }
    let mut dir = vec![0u8; BS as usize];
    let mut p = 0;
    for r in &recs {
        if hostile != IsoHostile::RecordCrossesSector {
            assert!(p + r.len() <= dir.len());
        }
        let end = (p + r.len()).min(dir.len());
        dir[p..end].copy_from_slice(&r[..end - p]);
        p += r.len();
    }
    if hostile == IsoHostile::RecordCrossesSector {
        let mut i = 0;
        while p + 44 <= BS as usize - 10 {
            let r = dir_record(format!("D{i:07}.BIN;1").as_bytes(), 0, 0, 0);
            dir[p..p + r.len()].copy_from_slice(&r);
            p += r.len();
            i += 1;
        }
        let r = dir_record(b"CROSS.BIN;1", 0, 0, 0);
        let n = BS as usize - p;
        dir[p..].copy_from_slice(&r[..n]);
    }
    let total = next + 1;
    let f = OpenOptions::new().create(true).truncate(true).write(true).read(true).open(path).unwrap();
    f.set_len(total * BS).unwrap();
    let mut pvd = vec![0u8; BS as usize];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[40..72].fill(b' ');
    pvd[40..50].copy_from_slice(b"MULTI_TEST");
    both32(&mut pvd, 80, total as u32);
    both16(&mut pvd, 120, 1);
    both16(&mut pvd, 124, 1);
    both16(&mut pvd, 128, BS as u16);
    let root = dir_record(&[0], root_lba, BS as u32, 2);
    pvd[156..156 + 34].copy_from_slice(&root[..34]);
    pvd[881] = 1;
    f.write_all_at(&pvd, 16 * BS).unwrap();
    let mut term = vec![0u8; BS as usize];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;
    f.write_all_at(&term, 17 * BS).unwrap();
    f.write_all_at(&dir, u64::from(root_lba) * BS).unwrap();
    let mut buf = vec![0u8; 1 << 20];
    for (lba, off, n) in writes {
        let mut done = 0;
        while done < n {
            let c = (n - done).min(buf.len() as u64);
            if !data.is_zero(off + done, c) {
                data.read(off + done, &mut buf[..c as usize]);
                f.write_all_at(&buf[..c as usize], lba * BS + done).unwrap();
            }
            done += c;
        }
    }
}
