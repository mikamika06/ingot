use std::collections::HashSet;

use super::{Builder, Extent, FsKind, Image, IsoTree, MAX_DEPTH, MAX_DIR_BYTES, image_err};
use crate::Error;

const SECTOR: u64 = 2048;
const MAX_DESCRIPTORS: u64 = 64;
const MAX_TOTAL_DIR_BYTES: u64 = 1 << 30;
const MAX_CE_HOPS: usize = 32;
const MAX_CE_BYTES: u64 = 64 << 10;
const MAX_TOTAL_CE_BYTES: u64 = 64 << 20;

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn is_joliet(b: &[u8]) -> bool {
    b[88] == 0x25 && b[89] == 0x2F && matches!(b[90], 0x40 | 0x43 | 0x45)
}

fn ucs2(b: &[u8]) -> String {
    let units = b.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c));
    char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect()
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| char::from(c)).collect()
}

fn utf8_or_latin1(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => latin1(b),
    }
}

fn strip_version(name: &str) -> &str {
    match name.rfind(';') {
        Some(i) if name[i + 1..].bytes().all(|c| c.is_ascii_digit()) => &name[..i],
        _ => name,
    }
}

#[derive(Default)]
struct Susp {
    name: Option<String>,
    relocated: bool,
    symlink: bool,
    child: Option<u32>,
}

struct Ctx<'a> {
    img: &'a Image<'a>,
    fs: &'static str,
    bs: u64,
    joliet: bool,
    rr_skip: Option<usize>,
    dir_bytes: u64,
    ce_bytes: std::cell::Cell<u64>,
}

impl Ctx<'_> {
    fn err(&self, msg: impl std::fmt::Display) -> Error {
        image_err(self.fs, msg)
    }

    fn susp(&self, first: &[u8]) -> Result<Susp, Error> {
        let mut out = Susp::default();
        let mut nm = Vec::new();
        let mut area = first.to_vec();
        let mut hops = 0;
        loop {
            let mut pos = 0;
            let mut next = None;
            while pos + 4 <= area.len() {
                let len = area[pos + 2] as usize;
                if len < 4 || pos + len > area.len() {
                    break;
                }
                let e = &area[pos..pos + len];
                match &e[..2] {
                    b"NM" if len >= 5 && e[4] & 0x06 == 0 => nm.extend_from_slice(&e[5..]),
                    b"CE" if len >= 28 => next = Some((u32le(e, 4), u32le(e, 12), u32le(e, 20))),
                    b"RE" => out.relocated = true,
                    b"CL" if len >= 12 => out.child = Some(u32le(e, 4)),
                    b"SL" => out.symlink = true,
                    b"ST" => break,
                    _ => {}
                }
                pos += len;
            }
            let Some((block, off, len)) = next else { break };
            hops += 1;
            if hops > MAX_CE_HOPS || u64::from(len) > MAX_CE_BYTES {
                return Err(self.err("a Rock Ridge continuation area is too long or loops"));
            }
            self.ce_bytes.set(self.ce_bytes.get() + u64::from(len));
            if self.ce_bytes.get() > MAX_TOTAL_CE_BYTES {
                return Err(self.err("its Rock Ridge continuation areas add up to more than 64 MiB"));
            }
            let at = u64::from(block) * self.bs + u64::from(off);
            area = self.img.read(at, len as usize, self.fs, "a Rock Ridge continuation area")?;
        }
        if !nm.is_empty() {
            out.name = Some(utf8_or_latin1(&nm));
        }
        Ok(out)
    }

    fn dir_size_at(&self, lba: u32) -> Result<u64, Error> {
        let b = self.img.read(u64::from(lba) * self.bs, 34, self.fs, "a relocated directory")?;
        if b[0] < 34 || b[32] != 1 || b[33] != 0 {
            return Err(self.err("a Rock Ridge child link does not point to a directory"));
        }
        Ok(u64::from(u32le(&b, 10)))
    }

    fn read_dir(&mut self, lba: u64, size: u64, path: &str) -> Result<Vec<u8>, Error> {
        if size > MAX_DIR_BYTES {
            return Err(self.err(format!("directory \"/{path}\" is {size} bytes long, more than allowed")));
        }
        self.dir_bytes += size;
        if self.dir_bytes > MAX_TOTAL_DIR_BYTES {
            return Err(self.err("its directories add up to more than 1 GiB"));
        }
        let off = lba.checked_mul(self.bs).ok_or_else(|| self.err("a directory lies beyond the end of the image"))?;
        self.img.read(off, size as usize, self.fs, "a directory")
    }

    fn walk(&mut self, root_lba: u64, root_size: u64, b: &mut Builder) -> Result<(), Error> {
        let mut visited = HashSet::from([root_lba]);
        let mut stack = vec![(String::new(), root_lba, root_size, 0usize)];
        while let Some((path, lba, size, depth)) = stack.pop() {
            let data = self.read_dir(lba, size, &path)?;
            let shown = format!("/{path}");
            let mut pending: Option<(String, Vec<Extent>, u64)> = None;
            let mut pos = 0usize;
            while pos < data.len() {
                let sector_end = ((pos / SECTOR as usize + 1) * SECTOR as usize).min(data.len());
                let len = data[pos] as usize;
                if len == 0 {
                    pos = sector_end;
                    continue;
                }
                if len < 34 || pos + len > sector_end {
                    return Err(self.err(format!("a directory record in \"{shown}\" is malformed")));
                }
                let r = &data[pos..pos + len];
                pos += len;
                let nl = r[32] as usize;
                if 33 + nl > len {
                    return Err(self.err(format!("a directory record in \"{shown}\" has a name longer than itself")));
                }
                let raw_name = &r[33..33 + nl];
                if nl == 1 && raw_name[0] <= 1 {
                    continue;
                }
                let flags = r[25];
                if flags & 0x04 != 0 {
                    continue;
                }
                if r[26] != 0 || r[27] != 0 {
                    return Err(self.err(format!("\"{shown}\" holds an interleaved file, which is not supported")));
                }
                let mut is_dir = flags & 0x02 != 0;
                let mut start = u64::from(u32le(r, 2)) + u64::from(r[1]);
                let mut dlen = u64::from(u32le(r, 10));
                let mut name = if self.joliet {
                    strip_version(&ucs2(raw_name)).to_string()
                } else {
                    let n = latin1(raw_name);
                    let n = strip_version(&n);
                    if is_dir { n.to_string() } else { n.strip_suffix('.').unwrap_or(n).to_string() }
                };
                if let Some(skip) = self.rr_skip {
                    let su_start = 33 + nl + (1 - nl % 2) + skip;
                    let su = r.get(su_start..).unwrap_or(&[]);
                    let s = self.susp(su)?;
                    if s.relocated {
                        continue;
                    }
                    if s.symlink {
                        b.skip()?;
                        continue;
                    }
                    if let Some(n) = s.name {
                        name = n;
                    }
                    if let Some(cl) = s.child {
                        is_dir = true;
                        start = u64::from(cl);
                        dlen = self.dir_size_at(cl)?;
                    }
                }
                let child = b.child_path(&path, &name)?;
                if is_dir {
                    if pending.is_some() || flags & 0x80 != 0 {
                        return Err(self.err(format!("directory \"{child}\" is mixed into a multi-extent file")));
                    }
                    if depth + 1 > MAX_DEPTH {
                        return Err(self.err(format!("directories are nested more than {MAX_DEPTH} levels deep")));
                    }
                    if !visited.insert(start) {
                        return Err(self.err(format!("directory \"{child}\" loops back to a directory seen before")));
                    }
                    b.add_dir(child.clone())?;
                    stack.push((child, start, dlen, depth + 1));
                    continue;
                }
                let mut ext = Vec::new();
                if dlen > 0 {
                    let off = start
                        .checked_mul(self.bs)
                        .ok_or_else(|| self.err("a file lies beyond the end of the image"))?;
                    self.img.check_range(off, dlen, self.fs, &format!("\"{child}\""))?;
                    ext.push(Extent { offset: off, len: dlen, recorded: true });
                }
                let (exts, total) = match pending.take() {
                    Some((pname, mut exts, total)) => {
                        if pname != name {
                            return Err(
                                self.err(format!("multi-extent file \"{pname}\" in \"{shown}\" is not finished"))
                            );
                        }
                        for e in ext {
                            super::push_extent(&mut exts, e);
                        }
                        (exts, total + dlen)
                    }
                    None => (ext, dlen),
                };
                if flags & 0x80 != 0 {
                    pending = Some((name, exts, total));
                    continue;
                }
                b.add_file(child, total, exts)?;
            }
            if let Some((pname, _, _)) = pending {
                return Err(self.err(format!("multi-extent file \"{pname}\" in \"{shown}\" is not finished")));
            }
        }
        Ok(())
    }
}

fn rock_ridge_skip(img: &Image, bs: u64, root_lba: u64) -> Option<usize> {
    let b = img.try_read(root_lba.checked_mul(bs)?, 255)?;
    let len = b[0] as usize;
    if len < 34 || b[32] != 1 {
        return None;
    }
    let su = &b[34..len];
    (su.len() >= 7 && &su[..2] == b"SP" && su[2] >= 7 && su[4] == 0xBE && su[5] == 0xEF).then(|| su[6] as usize)
}

pub(super) fn read(img: &Image) -> Result<Option<IsoTree>, Error> {
    let mut pvd = None;
    let mut joliet = None;
    for i in 0..MAX_DESCRIPTORS {
        let Some(b) = img.try_read((16 + i) * SECTOR, SECTOR as usize) else { break };
        if &b[1..6] != b"CD001" {
            break;
        }
        match b[0] {
            1 if pvd.is_none() => pvd = Some(b),
            2 if joliet.is_none() && is_joliet(&b) => joliet = Some(b),
            255 => break,
            _ => {}
        }
    }
    let (desc, kind, fs) = match (joliet, pvd) {
        (Some(j), _) => (j, FsKind::Joliet, "Joliet"),
        (None, Some(p)) => (p, FsKind::Iso9660, "ISO 9660"),
        (None, None) => return Ok(None),
    };
    let bs = u64::from(u16::from_le_bytes([desc[128], desc[129]]));
    if !matches!(bs, 512 | 1024 | 2048) {
        return Err(image_err(fs, format!("its logical block size {bs} is not supported")));
    }
    let root = &desc[156..190];
    if root[0] < 34 {
        return Err(image_err(fs, "the root directory record is malformed"));
    }
    let root_lba = u64::from(u32le(root, 2)) + u64::from(root[1]);
    let root_size = u64::from(u32le(root, 10));
    let label = if kind == FsKind::Joliet { ucs2(&desc[40..72]) } else { latin1(&desc[40..72]) };
    let label = label.trim_end_matches([' ', '\0']).to_string();
    let rr_skip = if kind == FsKind::Iso9660 { rock_ridge_skip(img, bs, root_lba) } else { None };
    let mut ctx =
        Ctx { img, fs, bs, joliet: kind == FsKind::Joliet, rr_skip, dir_bytes: 0, ce_bytes: Default::default() };
    let mut builder = Builder::new(fs);
    ctx.walk(root_lba, root_size, &mut builder)?;
    builder.finish(kind, label).map(Some)
}
