use std::io::{self, Read};
use std::sync::Arc;

use super::OpenFile;
use super::geometry::Geometry;
use super::tree::PlacedFile;

pub(super) const EOC: u32 = 0x0fff_ffff;
const FAT0: u32 = 0x0fff_fff8;

#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Zero,
    Mbr,
    Reserved,
    Fat,
    Dirs,
    File(usize),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Segment {
    pub start: u64,
    pub len: u64,
    pub part: Part,
}

pub(super) struct Planned {
    pub mbr: Vec<u8>,
    pub reserved: Vec<u8>,
    pub dirs: Vec<u8>,
    pub ends: Vec<u32>,
    pub next_free: u32,
    pub files: Vec<PlacedFile>,
    pub paths: Vec<String>,
    pub sizes: Vec<u64>,
    pub segments: Vec<Segment>,
}

impl Planned {
    pub(super) fn segments(geo: &Geometry, mbr_len: u64, dirs_len: u64, files: &[PlacedFile]) -> Vec<Segment> {
        let mut s = Vec::new();
        let mut push = |start: u64, len: u64, part: Part| {
            if len > 0 {
                s.push(Segment { start, len, part });
            }
        };
        push(0, mbr_len, Part::Mbr);
        push(mbr_len, geo.partition_offset - mbr_len, Part::Zero);
        push(geo.partition_offset, geo.fat_offset(0) - geo.partition_offset, Part::Reserved);
        push(geo.fat_offset(0), geo.fat_bytes(), Part::Fat);
        push(geo.fat_offset(1), geo.fat_bytes(), Part::Fat);
        push(geo.fat_offset(2), geo.data_offset - geo.fat_offset(2), Part::Zero);
        push(geo.data_offset, dirs_len, Part::Dirs);
        for (slot, f) in files.iter().enumerate() {
            push(geo.cluster_offset(f.cluster), f.clusters as u64 * geo.cluster_size as u64, Part::File(slot));
        }
        s
    }

    pub(super) fn fat_fill(&self, byte_off: u64, out: &mut [u8]) {
        let mut e = byte_off / 4;
        let mut skip = (byte_off % 4) as usize;
        let mut idx = self.ends.partition_point(|&x| (x as u64) < e);
        let mut i = 0;
        while i < out.len() {
            if e >= self.next_free as u64 {
                out[i..].fill(0);
                return;
            }
            let v = match e {
                0 => FAT0,
                1 => EOC,
                _ => {
                    while (self.ends[idx] as u64) < e {
                        idx += 1;
                    }
                    if self.ends[idx] as u64 == e { EOC } else { e as u32 + 1 }
                }
            };
            let bytes = v.to_le_bytes();
            let take = (4 - skip).min(out.len() - i);
            out[i..i + take].copy_from_slice(&bytes[skip..skip + take]);
            i += take;
            skip = 0;
            e += 1;
        }
    }
}

pub(super) struct FatStream {
    pub plan: Arc<Planned>,
    pub open: OpenFile,
    pub pos: u64,
    pub seg: usize,
    pub src: Option<Box<dyn Read + Send>>,
    pub failed: Option<(io::ErrorKind, String)>,
}

fn read_some(src: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match src.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            r => return r,
        }
    }
}

impl FatStream {
    pub(super) fn failing(plan: Arc<Planned>, open: OpenFile, kind: io::ErrorKind, msg: String) -> FatStream {
        FatStream { plan, open, pos: 0, seg: 0, src: None, failed: Some((kind, msg)) }
    }

    fn file_step(&mut self, slot: usize, off: u64, out: &mut [u8]) -> io::Result<usize> {
        let plan = Arc::clone(&self.plan);
        let f = &plan.files[slot];
        let path = &plan.paths[f.index];
        if off >= f.size {
            out.fill(0);
            return Ok(out.len());
        }
        if self.src.is_none() {
            let src = (self.open)(f.index).map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
            self.src = Some(src);
        }
        let src = self.src.as_mut().expect("source");
        let want = out.len().min((f.size - off) as usize);
        let got =
            read_some(&mut **src, &mut out[..want]).map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
        if got == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{path}: the source ended after {off} of {} bytes", f.size),
            ));
        }
        if off + got as u64 == f.size {
            let mut probe = [0u8; 1];
            let extra =
                read_some(&mut **src, &mut probe).map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
            self.src = None;
            if extra != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{path}: the source has more data than its declared size of {} bytes", f.size),
                ));
            }
        }
        Ok(got)
    }

    fn step(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let plan = Arc::clone(&self.plan);
        let seg = plan.segments[self.seg];
        let off = self.pos - seg.start;
        let want = (seg.len - off).min(out.len() as u64) as usize;
        let out = &mut out[..want];
        let o = off as usize;
        let n = match seg.part {
            Part::Zero => {
                out.fill(0);
                want
            }
            Part::Mbr => {
                out.copy_from_slice(&plan.mbr[o..o + want]);
                want
            }
            Part::Reserved => {
                out.copy_from_slice(&plan.reserved[o..o + want]);
                want
            }
            Part::Dirs => {
                out.copy_from_slice(&plan.dirs[o..o + want]);
                want
            }
            Part::Fat => {
                plan.fat_fill(off, out);
                want
            }
            Part::File(slot) => self.file_step(slot, off, out)?,
        };
        self.pos += n as u64;
        if self.pos == seg.start + seg.len {
            self.seg += 1;
        }
        Ok(n)
    }
}

impl Read for FatStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some((kind, msg)) = &self.failed {
            return Err(io::Error::new(*kind, msg.clone()));
        }
        let mut n = 0;
        while n < buf.len() && self.seg < self.plan.segments.len() {
            match self.step(&mut buf[n..]) {
                Ok(k) => n += k,
                Err(e) => {
                    self.src = None;
                    self.failed = Some((e.kind(), e.to_string()));
                    return Err(e);
                }
            }
        }
        Ok(n)
    }
}
