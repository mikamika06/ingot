use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::Error;
use crate::xzindex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Gzip,
    Xz,
    Zstd,
    Bzip2,
    Zip,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Raw => "raw image",
            Format::Gzip => "gzip",
            Format::Xz => "xz",
            Format::Zstd => "zstd",
            Format::Bzip2 => "bzip2",
            Format::Zip => "zip",
        }
    }

    pub fn is_compressed(self) -> bool {
        self != Format::Raw
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZipMethod {
    Stored,
    Deflate,
    Bzip2,
    Zstd,
    Xz,
}

#[derive(Clone, Debug)]
struct ZipEntry {
    method: ZipMethod,
    data_start: u64,
    compressed_size: u64,
    crc32: u32,
}

#[derive(Clone, Debug)]
pub struct ImageInfo {
    pub path: PathBuf,
    pub format: Format,
    pub file_size: u64,
    pub image_size: Option<u64>,
    pub inner_name: Option<String>,
    zip: Option<ZipEntry>,
    xz_streams: u32,
}

impl ImageInfo {
    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    pub fn source_total(&self) -> u64 {
        match &self.zip {
            Some(z) => z.compressed_size,
            None => self.file_size,
        }
    }
}

const IMAGE_EXTS: [&str; 6] = ["img", "iso", "raw", "bin", "dd", "hddimg"];

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn inspect(path: &Path) -> Result<ImageInfo, Error> {
    let meta = std::fs::metadata(path).map_err(|e| Error::io(format!("Cannot open {}", path.display()), e))?;
    if !meta.is_file() {
        return Err(Error::Image(format!("{} is not a regular file.", path.display())));
    }
    let file_size = meta.len();
    if file_size == 0 {
        return Err(Error::Image("The image file is empty.".into()));
    }
    let f = File::open(path).map_err(|e| Error::io(format!("Cannot open {}", path.display()), e))?;
    let mut head = [0u8; 16];
    let n = read_prefix(&f, &mut head)?;
    let head = &head[..n];
    let format = sniff(head);
    let mut info = ImageInfo {
        path: path.to_path_buf(),
        format,
        file_size,
        image_size: None,
        inner_name: None,
        zip: None,
        xz_streams: 0,
    };
    match format {
        Format::Raw => {
            if looks_like_udif(&f, file_size) {
                return Err(Error::Image(
                    "This is a macOS .dmg disk image. Ingot writes raw images (.img, .iso) and their compressed forms; convert the .dmg with `hdiutil convert -format UDTO` first.".into(),
                ));
            }
            info.image_size = Some(file_size);
        }
        Format::Xz => {
            match xzindex::summarize(&f, file_size) {
                Some(s) => {
                    info.image_size = Some(s.uncompressed);
                    info.xz_streams = s.streams;
                }
                None => {
                    return Err(Error::Image(
                        "The .xz file is damaged or incomplete (its index could not be read). Download it again.".into(),
                    ));
                }
            }
        }
        Format::Zip => {
            let (entry, name, size) = pick_zip_entry(f)?;
            info.zip = Some(entry);
            info.inner_name = Some(name);
            info.image_size = Some(size);
        }
        Format::Gzip | Format::Zstd | Format::Bzip2 => {}
    }
    if info.image_size == Some(0) {
        return Err(Error::Image("The image is empty.".into()));
    }
    Ok(info)
}

fn read_prefix(f: &File, buf: &mut [u8]) -> Result<usize, Error> {
    let mut got = 0;
    while got < buf.len() {
        match f.read_at(&mut buf[got..], got as u64) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::io("Cannot read the image", e)),
        }
    }
    Ok(got)
}

fn sniff(head: &[u8]) -> Format {
    if head.starts_with(&[0x1F, 0x8B]) {
        Format::Gzip
    } else if head.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
        Format::Xz
    } else if head.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        Format::Zstd
    } else if head.len() >= 4 && head.starts_with(b"BZh") && (b'1'..=b'9').contains(&head[3]) {
        Format::Bzip2
    } else if head.starts_with(b"PK\x03\x04") {
        Format::Zip
    } else {
        Format::Raw
    }
}

fn looks_like_udif(f: &File, size: u64) -> bool {
    if size < 512 {
        return false;
    }
    let mut trailer = [0u8; 4];
    f.read_exact_at(&mut trailer, size - 512).is_ok() && &trailer == b"koly"
}

#[allow(deprecated)]
fn zip_method(m: zip::CompressionMethod) -> Option<ZipMethod> {
    match m {
        zip::CompressionMethod::Stored => Some(ZipMethod::Stored),
        zip::CompressionMethod::Unsupported(8) => Some(ZipMethod::Deflate),
        zip::CompressionMethod::Unsupported(12) => Some(ZipMethod::Bzip2),
        zip::CompressionMethod::Unsupported(93) => Some(ZipMethod::Zstd),
        zip::CompressionMethod::Unsupported(95) => Some(ZipMethod::Xz),
        _ => None,
    }
}

fn pick_zip_entry(f: File) -> Result<(ZipEntry, String, u64), Error> {
    let bad = |e: zip::result::ZipError| Error::Image(format!("The zip archive could not be read: {e}"));
    let mut archive = zip::ZipArchive::new(f).map_err(bad)?;
    let mut best: Option<(usize, u64, bool)> = None;
    let mut files = 0usize;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(bad)?;
        if !entry.is_file() {
            continue;
        }
        files += 1;
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let preferred = IMAGE_EXTS.contains(&ext_of(&name).as_str());
        let size = entry.size();
        let better = match best {
            None => true,
            Some((_, bsize, bpref)) => (preferred && !bpref) || (preferred == bpref && size > bsize),
        };
        if better {
            best = Some((i, size, preferred));
        }
    }
    let Some((idx, _, preferred)) = best else {
        return Err(Error::Image("The zip archive contains no files.".into()));
    };
    if !preferred && files > 1 {
        return Err(Error::Image(
            "The zip archive has several files and none of them is a disk image (.img, .iso, .raw, .bin).".into(),
        ));
    }
    let entry = archive.by_index_raw(idx).map_err(bad)?;
    let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
    if entry.encrypted() {
        return Err(Error::Image(format!("{name} inside the zip is encrypted.")));
    }
    let method = zip_method(entry.compression()).ok_or_else(|| {
        Error::Image(format!("{name} inside the zip uses an unsupported compression method ({}).", entry.compression()))
    })?;
    let data_start = entry
        .data_start()
        .ok_or_else(|| Error::Image("The zip archive could not be read: missing data offset.".into()))?;
    Ok((
        ZipEntry { method, data_start, compressed_size: entry.compressed_size(), crc32: entry.crc32() },
        name.clone(),
        entry.size(),
    ))
}

#[derive(Default, Clone)]
pub struct Counter(Arc<AtomicU64>);

impl Counter {
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

struct Counting<R> {
    inner: R,
    count: Arc<AtomicU64>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

struct CrcCheck<R> {
    inner: R,
    hasher: crc32fast::Hasher,
    expected: u32,
    expected_len: u64,
    seen: u64,
    done: bool,
}

impl<R: Read> Read for CrcCheck<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n == 0 {
            self.done = true;
            let crc = std::mem::take(&mut self.hasher).finalize();
            if self.seen != self.expected_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("zip entry ended after {} of {} bytes", self.seen, self.expected_len),
                ));
            }
            if crc != self.expected {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "zip entry CRC-32 mismatch"));
            }
            return Ok(0);
        }
        self.seen += n as u64;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}

pub struct Source {
    pub reader: Box<dyn Read + Send>,
    pub consumed: Counter,
}

fn xz_threads() -> u32 {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 16) as u32
}

fn xz_reader<R: Read + Send + 'static>(r: R, streams: u32) -> Result<Box<dyn Read + Send>, Error> {
    if streams == 1 {
        let stream = liblzma::stream::MtStreamBuilder::new()
            .threads(xz_threads())
            .memlimit_stop(u64::MAX)
            .decoder()
            .map_err(|e| Error::Image(format!("Cannot start the xz decoder: {e}")))?;
        Ok(Box::new(liblzma::read::XzDecoder::new_stream(r, stream)))
    } else {
        Ok(Box::new(liblzma::read::XzDecoder::new_multi_decoder(r)))
    }
}

pub fn open(info: &ImageInfo) -> Result<Source, Error> {
    let mut f = File::open(&info.path).map_err(|e| Error::io(format!("Cannot open {}", info.path.display()), e))?;
    let count = Arc::new(AtomicU64::new(0));
    let consumed = Counter(count.clone());
    let reader: Box<dyn Read + Send> = match info.format {
        Format::Raw => Box::new(Counting { inner: f, count }),
        Format::Gzip => {
            let c = Counting { inner: BufReader::with_capacity(1 << 20, f), count };
            Box::new(flate2::read::MultiGzDecoder::new(c))
        }
        Format::Xz => {
            let c = Counting { inner: f, count };
            xz_reader(c, info.xz_streams)?
        }
        Format::Zstd => {
            let c = Counting { inner: f, count };
            let mut d = zstd::stream::read::Decoder::new(c)
                .map_err(|e| Error::Image(format!("Cannot start the zstd decoder: {e}")))?;
            d.window_log_max(31).map_err(|e| Error::Image(format!("Cannot configure the zstd decoder: {e}")))?;
            Box::new(d)
        }
        Format::Bzip2 => {
            let c = Counting { inner: f, count };
            Box::new(bzip2::read::MultiBzDecoder::new(c))
        }
        Format::Zip => {
            let z = info.zip.clone().ok_or_else(|| Error::Image("zip entry missing".into()))?;
            f.seek(SeekFrom::Start(z.data_start)).map_err(|e| Error::io("Cannot read the zip archive", e))?;
            let raw = Counting { inner: f.take(z.compressed_size), count };
            let inner: Box<dyn Read + Send> = match z.method {
                ZipMethod::Stored => Box::new(raw),
                ZipMethod::Deflate => Box::new(flate2::read::DeflateDecoder::new(BufReader::with_capacity(1 << 20, raw))),
                ZipMethod::Bzip2 => Box::new(bzip2::read::BzDecoder::new(raw)),
                ZipMethod::Zstd => {
                    let mut d = zstd::stream::read::Decoder::new(raw)
                        .map_err(|e| Error::Image(format!("Cannot start the zstd decoder: {e}")))?;
                    d.window_log_max(31).map_err(|e| Error::Image(format!("Cannot configure the zstd decoder: {e}")))?;
                    Box::new(d)
                }
                ZipMethod::Xz => Box::new(liblzma::read::XzDecoder::new(raw)),
            };
            Box::new(CrcCheck {
                inner,
                hasher: crc32fast::Hasher::new(),
                expected: z.crc32,
                expected_len: info.image_size.unwrap_or(0),
                seen: 0,
                done: false,
            })
        }
    };
    Ok(Source { reader, consumed })
}
