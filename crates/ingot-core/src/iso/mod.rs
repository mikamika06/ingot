mod iso9660;
mod udf;

use std::borrow::{Borrow, Cow};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use crate::Error;

pub(crate) const MAX_ENTRIES: usize = 1_000_000;
pub(crate) const MAX_DEPTH: usize = 128;
pub(crate) const MAX_DIR_BYTES: u64 = 64 << 20;
pub(crate) const MAX_FILE_EXTENTS: usize = 1 << 20;
pub(crate) const MAX_TOTAL_EXTENTS: usize = 4 << 20;
pub(crate) const MAX_FILE_SIZE: u64 = 1 << 42;
const MAX_PATH_BYTES: usize = 4096;
const MAX_TOTAL_PATH_BYTES: usize = 256 << 20;
const READ_CHUNK: usize = 1 << 20;
const MAX_LANG_INI: u64 = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FsKind {
    Udf,
    Joliet,
    Iso9660,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Extent {
    pub offset: u64,
    pub len: u64,
    pub recorded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IsoFile {
    pub path: String,
    pub size: u64,
    pub extents: Vec<Extent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsoTree {
    pub kind: FsKind,
    pub label: String,
    pub files: Vec<IsoFile>,
    pub dirs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WinArch {
    X64,
    Arm64,
    X86,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsoMode {
    Hybrid,
    Windows { arch: WinArch, install_image: String, install_size: u64, ui_language: Option<String> },
    DataOnly,
}

impl IsoTree {
    pub fn find(&self, path: &str) -> Option<&IsoFile> {
        let p = path.trim_start_matches('/');
        self.files.iter().find(|f| f.path == p).or_else(|| self.files.iter().find(|f| f.path.eq_ignore_ascii_case(p)))
    }

    pub fn has_dir(&self, path: &str) -> bool {
        let p = path.trim_start_matches('/').trim_end_matches('/');
        p.is_empty() || self.dirs.iter().any(|d| d.eq_ignore_ascii_case(p))
    }

    pub fn total_file_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

impl IsoFile {
    pub fn reader<'a>(&'a self, iso: &'a File) -> impl Read + Send + 'a {
        Stream::new(iso, Cow::Borrowed(&self.extents), self.size)
    }

    pub fn recorded_bytes(&self) -> u64 {
        self.extents.iter().filter(|e| e.recorded).map(|e| e.len).sum()
    }
}

pub fn open_reader(iso: Arc<File>, file: IsoFile) -> Box<dyn Read + Send> {
    let size = file.size;
    Box::new(Stream::new(iso, Cow::Owned(file.extents), size))
}

pub fn read_tree(file: &File) -> Result<IsoTree, Error> {
    let len = file.metadata().map_err(|e| Error::io("Reading the size of the ISO image", e))?.len();
    let img = Image { file, len };
    if let Some(tree) = udf::read(&img)? {
        return Ok(tree);
    }
    if let Some(tree) = iso9660::read(&img)? {
        return Ok(tree);
    }
    Err(Error::Image("This file holds no ISO 9660 or UDF file system, so it is not a readable ISO image.".into()))
}

pub fn detect_mode(path: &Path) -> Result<(IsoMode, Option<IsoTree>), Error> {
    let file = File::open(path).map_err(|e| Error::io(format!("Opening {}", path.display()), e))?;
    let hybrid = has_partition_table(&file)?;
    match read_tree(&file) {
        Ok(tree) => {
            if let Some(mode) = windows_mode(&tree, &file) {
                return Ok((mode, Some(tree)));
            }
            let mode = if hybrid { IsoMode::Hybrid } else { IsoMode::DataOnly };
            Ok((mode, Some(tree)))
        }
        Err(e) if hybrid && !matches!(e, Error::Io { .. }) => Ok((IsoMode::Hybrid, None)),
        Err(e) => Err(e),
    }
}

fn has_partition_table(file: &File) -> Result<bool, Error> {
    let mut head = vec![0u8; 4096];
    let mut got = 0;
    while got < head.len() {
        match file.read_at(&mut head[got..], got as u64) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Error::io("Reading the start of the ISO image", e)),
        }
    }
    head.truncate(got);
    let mbr = head.len() >= 512
        && head[510] == 0x55
        && head[511] == 0xAA
        && head[446..510].chunks(16).any(|entry| entry.iter().any(|&b| b != 0));
    let gpt = [512usize, 2048].iter().any(|&off| head.len() >= off + 8 && &head[off..off + 8] == b"EFI PART");
    Ok(mbr || gpt)
}

fn windows_mode(tree: &IsoTree, file: &File) -> Option<IsoMode> {
    let install = tree.find("sources/install.wim").or_else(|| tree.find("sources/install.esd"))?;
    let loaders = [
        ("efi/boot/bootx64.efi", WinArch::X64),
        ("efi/boot/bootaa64.efi", WinArch::Arm64),
        ("efi/boot/bootia32.efi", WinArch::X86),
    ];
    let arch = match loaders.iter().find(|(p, _)| tree.find(p).is_some()) {
        Some(&(_, arch)) => arch,
        None => {
            tree.find("bootmgr")?;
            let efi = tree.find("bootmgr.efi")?;
            pe_machine(&read_small(efi, file, 4096)?)?
        }
    };
    Some(IsoMode::Windows {
        arch,
        install_image: install.path.clone(),
        install_size: install.size,
        ui_language: ui_language(tree, file),
    })
}

fn read_small(f: &IsoFile, iso: &File, limit: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    f.reader(iso).take(limit).read_to_end(&mut out).ok()?;
    Some(out)
}

fn pe_machine(b: &[u8]) -> Option<WinArch> {
    if b.len() < 0x40 || &b[..2] != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(b[0x3C..0x40].try_into().ok()?) as usize;
    let hdr = b.get(pe..pe.checked_add(6)?)?;
    if &hdr[..4] != b"PE\0\0" {
        return None;
    }
    match u16::from_le_bytes([hdr[4], hdr[5]]) {
        0x8664 => Some(WinArch::X64),
        0xAA64 => Some(WinArch::Arm64),
        0x014C => Some(WinArch::X86),
        _ => None,
    }
}

fn ui_language(tree: &IsoTree, file: &File) -> Option<String> {
    if let Some(ini) = tree.find("sources/lang.ini")
        && let Some(bytes) = read_small(ini, file, MAX_LANG_INI)
        && let Some(lang) = lang_from_ini(&decode_text(&bytes))
    {
        return Some(lang);
    }
    tree.dirs.iter().find_map(|d| {
        let rest = d.get(..8).filter(|p| p.eq_ignore_ascii_case("sources/")).map(|_| &d[8..])?;
        (!rest.contains('/') && is_lang_tag(rest)).then(|| rest.to_string())
    })
}

fn decode_text(b: &[u8]) -> String {
    let utf16 = |bytes: &[u8], le: bool| {
        let units =
            bytes.as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) });
        char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect::<String>()
    };
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

fn lang_from_ini(text: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{FEFF}');
        if line.starts_with('[') {
            inside = line.eq_ignore_ascii_case("[Available UI Languages]");
            continue;
        }
        if !inside || line.is_empty() || line.starts_with(';') {
            continue;
        }
        let key = line.split('=').next().unwrap_or("").trim();
        if is_lang_tag(key) {
            return Some(key.to_string());
        }
    }
    None
}

fn is_lang_tag(s: &str) -> bool {
    let mut parts = s.split('-');
    let first = parts.next().unwrap_or("");
    if !(2..=3).contains(&first.len()) || !first.bytes().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let mut rest = 0;
    for p in parts {
        if !(2..=8).contains(&p.len()) || !p.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return false;
        }
        rest += 1;
    }
    rest >= 1
}

pub(crate) fn image_err(fs: &str, msg: impl std::fmt::Display) -> Error {
    Error::Image(format!("The {fs} file system in this ISO image is damaged or unsupported: {msg}."))
}

pub(crate) struct Image<'a> {
    pub file: &'a File,
    pub len: u64,
}

impl Image<'_> {
    pub fn read(&self, offset: u64, len: usize, fs: &str, what: &str) -> Result<Vec<u8>, Error> {
        let end = offset.checked_add(len as u64);
        if end.is_none_or(|e| e > self.len) {
            return Err(image_err(fs, format!("{what} at byte {offset} lies beyond the end of the image")));
        }
        let mut buf = vec![0u8; len];
        pread_exact(self.file, &mut buf, offset)
            .map_err(|e| Error::io(format!("Reading {what} at byte {offset}"), e))?;
        Ok(buf)
    }

    pub fn try_read(&self, offset: u64, len: usize) -> Option<Vec<u8>> {
        if offset.checked_add(len as u64)? > self.len {
            return None;
        }
        let mut buf = vec![0u8; len];
        pread_exact(self.file, &mut buf, offset).ok()?;
        Some(buf)
    }

    pub fn check_range(&self, offset: u64, len: u64, fs: &str, what: &str) -> Result<(), Error> {
        match offset.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(image_err(
                fs,
                format!(
                    "{what} (bytes {offset}..{}) lies beyond the end of the image ({} bytes); the file may be truncated",
                    offset.saturating_add(len),
                    self.len
                ),
            )),
        }
    }

    pub fn read_extents(&self, extents: &[Extent], size: u64, fs: &str, what: &str) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(size as usize);
        for e in extents {
            if e.recorded {
                let chunk = self.read(e.offset, e.len as usize, fs, what)?;
                out.extend_from_slice(&chunk);
            } else {
                out.resize(out.len() + e.len as usize, 0);
            }
        }
        out.truncate(size as usize);
        Ok(out)
    }
}

fn pread_exact(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buf.is_empty() {
        match file.read_at(buf, offset) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("the ISO image ends at byte {offset}, earlier than its file system says"),
                ));
            }
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(crate) fn push_extent(list: &mut Vec<Extent>, e: Extent) {
    if e.len == 0 {
        return;
    }
    if let Some(last) = list.last_mut() {
        if !last.recorded && !e.recorded {
            last.len += e.len;
            return;
        }
        if last.recorded && e.recorded && last.offset.checked_add(last.len) == Some(e.offset) {
            last.len += e.len;
            return;
        }
    }
    list.push(if e.recorded { e } else { Extent { offset: 0, ..e } });
}

pub(crate) fn trim_extents(fs: &str, path: &str, extents: Vec<Extent>, size: u64) -> Result<Vec<Extent>, Error> {
    let mut out = Vec::with_capacity(extents.len());
    let mut left = size;
    for e in extents {
        if left == 0 {
            break;
        }
        let take = e.len.min(left);
        push_extent(&mut out, Extent { len: take, ..e });
        left -= take;
    }
    if left > 0 {
        return Err(image_err(
            fs,
            format!("\"{path}\" is {size} bytes long but its extents hold only {} bytes", size - left),
        ));
    }
    Ok(out)
}

pub(crate) struct Builder {
    fs: &'static str,
    files: Vec<IsoFile>,
    dirs: Vec<String>,
    entries: usize,
    extents: usize,
    path_bytes: usize,
}

impl Builder {
    pub fn new(fs: &'static str) -> Self {
        Builder { fs, files: Vec::new(), dirs: Vec::new(), entries: 0, extents: 0, path_bytes: 0 }
    }

    pub fn child_path(&self, parent: &str, name: &str) -> Result<String, Error> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
            let shown: String = name.chars().map(|c| if c == '\0' { '?' } else { c }).collect();
            return Err(image_err(
                self.fs,
                format!("a directory entry has an unusable name \"{shown}\" in \"/{parent}\""),
            ));
        }
        let path = if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") };
        if path.len() > MAX_PATH_BYTES {
            return Err(image_err(
                self.fs,
                format!("a path under \"/{parent}\" is longer than {MAX_PATH_BYTES} bytes"),
            ));
        }
        Ok(path)
    }

    fn count(&mut self) -> Result<(), Error> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(image_err(self.fs, format!("it lists more than {MAX_ENTRIES} entries")));
        }
        Ok(())
    }

    pub fn skip(&mut self) -> Result<(), Error> {
        self.count()
    }

    fn add_path_bytes(&mut self, path: &str) -> Result<(), Error> {
        self.path_bytes += path.len();
        if self.path_bytes > MAX_TOTAL_PATH_BYTES {
            return Err(image_err(self.fs, "its paths add up to more than 256 MiB"));
        }
        Ok(())
    }

    pub fn add_dir(&mut self, path: String) -> Result<(), Error> {
        self.count()?;
        self.add_path_bytes(&path)?;
        self.dirs.push(path);
        Ok(())
    }

    pub fn add_file(&mut self, path: String, size: u64, extents: Vec<Extent>) -> Result<(), Error> {
        self.count()?;
        self.add_path_bytes(&path)?;
        if size > MAX_FILE_SIZE {
            return Err(image_err(self.fs, format!("\"{path}\" claims an absurd size of {size} bytes")));
        }
        self.extents += extents.len();
        if extents.len() > MAX_FILE_EXTENTS || self.extents > MAX_TOTAL_EXTENTS {
            return Err(image_err(self.fs, format!("\"{path}\" or the whole image is split into too many extents")));
        }
        self.files.push(IsoFile { path, size, extents });
        Ok(())
    }

    pub fn finish(mut self, kind: FsKind, label: String) -> Result<IsoTree, Error> {
        self.files.sort_by(|a, b| a.path.split('/').cmp(b.path.split('/')));
        self.dirs.sort_by(|a, b| a.split('/').cmp(b.split('/')));
        let mut seen = HashSet::with_capacity(self.files.len() + self.dirs.len());
        for p in self.dirs.iter().chain(self.files.iter().map(|f| &f.path)) {
            if !seen.insert(p.as_str()) {
                return Err(image_err(self.fs, format!("\"{p}\" appears more than once")));
            }
        }
        Ok(IsoTree { kind, label, files: self.files, dirs: self.dirs })
    }
}

struct Stream<'a, F> {
    file: F,
    extents: Cow<'a, [Extent]>,
    index: usize,
    within: u64,
    remaining: u64,
    buf: Vec<u8>,
    start: usize,
    end: usize,
}

impl<'a, F: Borrow<File>> Stream<'a, F> {
    fn new(file: F, extents: Cow<'a, [Extent]>, size: u64) -> Self {
        Stream { file, extents, index: 0, within: 0, remaining: size, buf: Vec::new(), start: 0, end: 0 }
    }

    fn fill(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut done = 0;
        while done < out.len() && self.remaining > 0 {
            let Some(ext) = self.extents.get(self.index).copied() else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "the file's extents end before its size"));
            };
            if self.within >= ext.len {
                self.index += 1;
                self.within = 0;
                continue;
            }
            let n = (out.len() - done).min((ext.len - self.within).min(self.remaining) as usize);
            let dst = &mut out[done..done + n];
            if ext.recorded {
                pread_exact(self.file.borrow(), dst, ext.offset + self.within)?;
            } else {
                dst.fill(0);
            }
            done += n;
            self.within += n as u64;
            self.remaining -= n as u64;
        }
        Ok(done)
    }
}

impl<F: Borrow<File>> Read for Stream<'_, F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.start == self.end {
            if self.remaining == 0 {
                return Ok(0);
            }
            if out.len() >= READ_CHUNK {
                return self.fill(out);
            }
            let want = (READ_CHUNK as u64).min(self.remaining) as usize;
            if self.buf.len() < want {
                self.buf.resize(want, 0);
            }
            let mut buf = std::mem::take(&mut self.buf);
            let got = self.fill(&mut buf[..want]);
            self.buf = buf;
            self.start = 0;
            self.end = got?;
        }
        let n = out.len().min(self.end - self.start);
        out[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
        self.start += n;
        Ok(n)
    }
}
