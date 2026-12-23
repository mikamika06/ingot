use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use xxhash_rust::xxh3::xxh3_128;

use crate::buf::AlignedBuf;
use crate::error::Error;
use crate::guard::{self, Approved, Drive};
use crate::image::{self, Counter, ImageInfo};
use crate::sys;

pub const DEFAULT_CHUNK: usize = 4 << 20;
const DEPTH: usize = 3;

pub enum Destination {
    File(PathBuf),
    Device(Approved),
}

impl Destination {
    pub fn file(path: impl Into<PathBuf>) -> Result<Destination, Error> {
        let path: PathBuf = path.into();
        refuse_device_path(&path)?;
        Ok(Destination::File(path))
    }

    pub fn device(approved: Approved) -> Destination {
        Destination::Device(approved)
    }

    pub fn label(&self) -> String {
        match self {
            Destination::File(p) => p.display().to_string(),
            Destination::Device(a) => a.drive().describe(),
        }
    }
}

fn refuse_device_path(path: &Path) -> Result<(), Error> {
    let refuse = |why: &str| {
        Err(Error::Refused(guard::Refusal { device: path.display().to_string(), reasons: vec![why.to_string()] }))
    };
    let text = path.to_string_lossy();
    let shm = |t: &str| t.starts_with("/dev/shm/") && !t.contains("/../");
    if (text.starts_with("/dev/") || text == "/dev") && !shm(&text) {
        return refuse("device paths must be chosen as drives, not as files");
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(|e| Error::io("Cannot resolve the output path", e))?.join(path)
    };
    if let Some(parent) = absolute.parent() {
        if let Ok(real) = parent.canonicalize() {
            if real.starts_with("/dev") && !real.starts_with("/dev/shm") {
                return refuse("the output folder is the device folder");
            }
        }
    }
    match std::fs::metadata(&absolute) {
        Ok(m) if !m.is_file() => refuse("the output path exists and is not a regular file"),
        _ => Ok(()),
    }
}

fn open_file_target(path: &Path, source: &Path) -> Result<File, Error> {
    refuse_device_path(path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| Error::io(format!("Cannot open {}", path.display()), e))?;
    let meta = file.metadata().map_err(|e| Error::io("Cannot inspect the output file", e))?;
    if !meta.is_file() {
        return Err(Error::Refused(guard::Refusal {
            device: path.display().to_string(),
            reasons: vec!["the opened output is not a regular file".into()],
        }));
    }
    if let Ok(src) = std::fs::metadata(source) {
        use std::os::unix::fs::MetadataExt;
        if src.dev() == meta.dev() && src.ino() == meta.ino() {
            return Err(Error::Refused(guard::Refusal {
                device: path.display().to_string(),
                reasons: vec!["the output file is the image itself".into()],
            }));
        }
    }
    file.set_len(0).map_err(|e| Error::io("Cannot truncate the output file", e))?;
    sys::set_nocache(&file);
    Ok(file)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    Auto,
    Never,
    Always,
}

#[derive(Clone, Debug)]
pub struct FlashOptions {
    pub verify: bool,
    pub eject: bool,
    pub chunk_size: usize,
    pub auth: AuthMode,
    pub file_size: Option<u64>,
}

impl Default for FlashOptions {
    fn default() -> Self {
        FlashOptions { verify: true, eject: true, chunk_size: DEFAULT_CHUNK, auth: AuthMode::Auto, file_size: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    PreparingFiles,
    Unmounting,
    Authorizing,
    Writing,
    Syncing,
    Verifying,
    Ejecting,
    CheckingBlocks,
    Done,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Preparing => "Checking the drive",
            Phase::PreparingFiles => "Preparing Windows files",
            Phase::Unmounting => "Unmounting",
            Phase::Authorizing if cfg!(target_os = "macos") => "Waiting for permission",
            Phase::Authorizing => "Opening the drive",
            Phase::Writing => "Writing",
            Phase::Syncing => "Flushing",
            Phase::Verifying => "Verifying",
            Phase::Ejecting => "Ejecting",
            Phase::CheckingBlocks => "Checking for bad blocks",
            Phase::Done => "Done",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub phase: Phase,
    pub bytes: u64,
    pub total: Option<u64>,
    pub fraction: f64,
    pub rate: f64,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub image_bytes: u64,
    pub write_secs: f64,
    pub verify_secs: Option<f64>,
    pub digest: u128,
    pub ejected: bool,
    pub eject_note: Option<String>,
    pub target: String,
}

struct RateMeter {
    samples: VecDeque<(Instant, u64)>,
    window: Duration,
}

impl RateMeter {
    fn new() -> Self {
        RateMeter { samples: VecDeque::new(), window: Duration::from_millis(2000) }
    }

    fn reset(&mut self) {
        self.samples.clear();
    }

    fn add(&mut self, now: Instant, bytes: u64) -> f64 {
        self.samples.push_back((now, bytes));
        while self.samples.len() > 2 && now.duration_since(self.samples[0].0) > self.window {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let dt = now.duration_since(t0).as_secs_f64();
        if dt <= 0.0 { 0.0 } else { (bytes.saturating_sub(b0)) as f64 / dt }
    }
}

pub(crate) struct Tracker<'a> {
    on: &'a mut dyn FnMut(&Progress),
    start: Instant,
    meter: RateMeter,
    last: Option<Instant>,
    phase: Phase,
}

impl<'a> Tracker<'a> {
    pub(crate) fn new(on: &'a mut dyn FnMut(&Progress)) -> Self {
        Tracker { on, start: Instant::now(), meter: RateMeter::new(), last: None, phase: Phase::Preparing }
    }

    pub(crate) fn phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.meter.reset();
        let now = Instant::now();
        self.meter.add(now, 0);
        self.last = Some(now);
        let p = Progress { phase, bytes: 0, total: None, fraction: 0.0, rate: 0.0, elapsed: self.start.elapsed() };
        (self.on)(&p);
    }

    pub(crate) fn tick(&mut self, bytes: u64, total: Option<u64>, fraction: f64, force: bool) {
        let now = Instant::now();
        let rate = self.meter.add(now, bytes);
        if !force {
            if let Some(last) = self.last {
                if now.duration_since(last) < Duration::from_millis(40) {
                    return;
                }
            }
        }
        self.last = Some(now);
        let p = Progress {
            phase: self.phase,
            bytes,
            total,
            fraction: fraction.clamp(0.0, 1.0),
            rate,
            elapsed: self.start.elapsed(),
        };
        (self.on)(&p);
    }
}

fn round_up(n: usize, block: usize) -> usize {
    n.div_ceil(block) * block
}

fn fill(reader: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match reader.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

struct Written {
    bytes: u64,
    hashes: Vec<u128>,
}

struct Plan<'a> {
    out: &'a File,
    capacity: Option<u64>,
    block: usize,
    chunk: usize,
    cancel: &'a AtomicBool,
}

fn write_stream(
    plan: &Plan<'_>,
    reader: Box<dyn Read + Send>,
    consumed: &Counter,
    source_total: u64,
    image_total: Option<u64>,
    tracker: &mut Tracker<'_>,
) -> Result<Written, Error> {
    let chunk = plan.chunk;
    let block = plan.block;
    let (full_tx, full_rx) = sync_channel::<Result<(AlignedBuf, usize), Error>>(DEPTH);
    let (free_tx, free_rx) = sync_channel::<AlignedBuf>(DEPTH + 2);
    for _ in 0..DEPTH + 1 {
        free_tx.send(AlignedBuf::new(chunk)).map_err(|_| Error::System("buffer pool".into()))?;
    }
    std::thread::scope(|s| {
        let producer = s.spawn(move || {
            let mut reader = reader;
            let mut hashes: Vec<u128> = Vec::new();
            while let Ok(mut buf) = free_rx.recv() {
                let n = match fill(&mut *reader, &mut buf.as_mut_slice()[..chunk]) {
                    Ok(n) => n,
                    Err(e) => {
                        let _ = full_tx.send(Err(Error::SourceRead { source: e }));
                        break;
                    }
                };
                if n == 0 {
                    break;
                }
                hashes.push(xxh3_128(&buf.as_slice()[..n]));
                if full_tx.send(Ok((buf, n))).is_err() || n < chunk {
                    break;
                }
            }
            hashes
        });

        let outcome = (|| -> Result<u64, Error> {
            let mut offset = 0u64;
            let mut ended = false;
            for msg in full_rx.iter() {
                let (mut buf, n) = msg?;
                if ended {
                    return Err(Error::System("internal error: data after the final block".into()));
                }
                if plan.cancel.load(Ordering::Relaxed) {
                    return Err(Error::Cancelled);
                }
                let padded = round_up(n, block);
                if padded > n {
                    buf.as_mut_slice()[n..padded].fill(0);
                }
                if n < chunk {
                    ended = true;
                }
                if let Some(cap) = plan.capacity {
                    if offset + padded as u64 > cap {
                        return Err(Error::TooLarge { image: offset + n as u64, capacity: cap });
                    }
                }
                plan.out
                    .write_all_at(&buf.as_slice()[..padded], offset)
                    .map_err(|e| Error::WriteFailed { offset, source: e })?;
                offset += n as u64;
                let fraction = match image_total {
                    Some(t) if t > 0 => offset as f64 / t as f64,
                    _ => consumed.get() as f64 / source_total.max(1) as f64,
                };
                tracker.tick(offset, image_total, fraction, false);
                let _ = free_tx.send(buf);
            }
            Ok(offset)
        })();
        drop(full_rx);
        drop(free_tx);
        let hashes = producer.join().map_err(|_| Error::System("the image reader crashed".into()))?;
        let bytes = outcome?;
        if plan.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if bytes == 0 {
            return Err(Error::Image("The image is empty.".into()));
        }
        if let Some(t) = image_total {
            if t != bytes {
                return Err(Error::Image(format!(
                    "The image ended after {bytes} bytes, but {t} were expected. The file may be truncated."
                )));
            }
        }
        tracker.tick(bytes, Some(bytes), 1.0, true);
        Ok(Written { bytes, hashes })
    })
}

fn verify_stream(plan: &Plan<'_>, written: &Written, tracker: &mut Tracker<'_>) -> Result<(), Error> {
    let chunk = plan.chunk;
    let block = plan.block;
    let total = written.bytes;
    let (full_tx, full_rx) = sync_channel::<Result<(AlignedBuf, usize, u64), Error>>(DEPTH);
    let (free_tx, free_rx) = sync_channel::<AlignedBuf>(DEPTH + 2);
    for _ in 0..DEPTH + 1 {
        free_tx.send(AlignedBuf::new(chunk)).map_err(|_| Error::System("buffer pool".into()))?;
    }
    let out = plan.out;
    std::thread::scope(|s| {
        s.spawn(move || {
            let mut offset = 0u64;
            while offset < total {
                let Ok(mut buf) = free_rx.recv() else { break };
                let len = (total - offset).min(chunk as u64) as usize;
                let read_len = round_up(len, block);
                if let Err(e) = out.read_exact_at(&mut buf.as_mut_slice()[..read_len], offset) {
                    let _ = full_tx.send(Err(Error::ReadBackFailed { offset, source: e }));
                    break;
                }
                if full_tx.send(Ok((buf, len, offset))).is_err() {
                    break;
                }
                offset += len as u64;
            }
        });
        let outcome = (|| -> Result<(), Error> {
            let mut index = 0usize;
            let mut checked = 0u64;
            for msg in full_rx.iter() {
                let (buf, len, offset) = msg?;
                if plan.cancel.load(Ordering::Relaxed) {
                    return Err(Error::Cancelled);
                }
                let expected = written.hashes.get(index).copied();
                if expected != Some(xxh3_128(&buf.as_slice()[..len])) {
                    return Err(Error::VerifyMismatch { offset, length: len as u64 });
                }
                index += 1;
                checked += len as u64;
                tracker.tick(checked, Some(total), checked as f64 / total.max(1) as f64, false);
                let _ = free_tx.send(buf);
            }
            if checked != total || index != written.hashes.len() {
                return Err(Error::System(format!("verification stopped after {checked} of {total} bytes")));
            }
            tracker.tick(checked, Some(total), 1.0, true);
            Ok(())
        })();
        drop(full_rx);
        drop(free_tx);
        outcome
    })
}

pub fn auth_prompt(name: &str, drive: &Drive) -> String {
    format!("Ingot needs permission to erase “{}” ({}) and write {} to it.", drive.name, crate::human_bytes(drive.size), name)
}

pub(crate) struct Opened {
    out: File,
    capacity: Option<u64>,
    block: usize,
    device: Option<Drive>,
}

pub(crate) fn source_on_target(drive: &Drive, path: &Path) -> bool {
    let Some((from, on)) = sys::mount_of(path) else { return false };
    let dev = sys::device_of_mount_source(&from);
    let same_disk = dev.as_deref().and_then(guard::whole_of).as_deref() == Some(drive.id.as_str());
    same_disk || drive.volumes.iter().any(|v| v == &on)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_target(
    dest: &Destination,
    sources: &[&Path],
    name: &str,
    needed: Option<u64>,
    file_size: Option<u64>,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    tracker: &mut Tracker<'_>,
) -> Result<Opened, Error> {
    match dest {
        Destination::File(path) => {
            let out = open_file_target(path, sources.first().copied().unwrap_or(Path::new("")))?;
            if let Some(size) = file_size {
                out.set_len(size).map_err(|e| Error::io("Cannot size the output file", e))?;
                return Ok(Opened { out, capacity: Some(size), block: 512, device: None });
            }
            Ok(Opened { out, capacity: None, block: 1, device: None })
        }
        Destination::Device(approved) => {
            let drive = approved.recheck()?;
            if sources.iter().any(|p| source_on_target(&drive, p)) {
                return Err(Error::SourceOnTarget);
            }
            if let Some(size) = needed {
                let rounded = size.div_ceil(drive.block_size) * drive.block_size;
                if rounded > drive.size {
                    return Err(Error::TooLarge { image: size, capacity: drive.size });
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if !sys::is_test_disk(&drive) || !drive.volumes.is_empty() {
                tracker.phase(Phase::Unmounting);
                sys::unmount_disk(&drive)?;
            }
            tracker.phase(Phase::Authorizing);
            let out = sys::open_raw(&drive, opts.auth, &auth_prompt(name, &drive))
                .map_err(|e| if cancel.load(Ordering::Relaxed) { Error::AuthCancelled } else { e })?;
            let again = approved.recheck()?;
            if !again.same_device(&drive) {
                return Err(Error::DriveChanged);
            }
            if !again.volumes.is_empty() && !sys::is_test_disk(&again) {
                return Err(Error::System(format!(
                    "The system mounted {} again before writing started. Nothing was written; try again.",
                    again.volumes.join(", ")
                )));
            }
            let block = drive.block_size as usize;
            let capacity = Some(drive.size);
            Ok(Opened { out, capacity, block, device: Some(drive) })
        }
    }
}

fn zero_range(out: &File, start: u64, len: u64, block: usize, verify: bool) -> Result<(), Error> {
    if len == 0 {
        return Ok(());
    }
    let size = (1usize << 20).max(block);
    let mut buf = AlignedBuf::new(size);
    buf.as_mut_slice().fill(0);
    let mut off = start;
    let end = start + len;
    while off < end {
        let n = ((end - off) as usize).min(size);
        if verify {
            out.read_exact_at(&mut buf.as_mut_slice()[..n], off).map_err(|e| Error::ReadBackFailed { offset: off, source: e })?;
            if buf.as_slice()[..n].iter().any(|&b| b != 0) {
                return Err(Error::VerifyMismatch { offset: off, length: n as u64 });
            }
        } else {
            out.write_all_at(&buf.as_slice()[..n], off).map_err(|e| Error::WriteFailed { offset: off, source: e })?;
        }
        off += n as u64;
    }
    Ok(())
}

pub(crate) struct Payload<'a> {
    pub reader: Box<dyn Read + Send>,
    pub consumed: &'a Counter,
    pub source_total: u64,
    pub image_total: Option<u64>,
    pub tail: Option<(u64, u64)>,
    pub extra: Vec<(u64, Fill)>,
}

#[derive(Clone, Debug)]
pub enum Fill {
    Bytes(std::sync::Arc<Vec<u8>>),
    Zero(u64),
}

impl Fill {
    pub fn len(&self) -> u64 {
        match self {
            Fill::Bytes(b) => b.len() as u64,
            Fill::Zero(n) => *n,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn bytes(data: Vec<u8>) -> Fill {
    Fill::Bytes(std::sync::Arc::new(data))
}

fn write_extra(out: &File, extra: &[(u64, Fill)], written: u64, capacity: Option<u64>, block: usize) -> Result<(), Error> {
    for (off, fill) in extra {
        let end = off + fill.len();
        if *off < round_up(written as usize, block) as u64 || capacity.is_some_and(|c| end > c) || off % block as u64 != 0 {
            return Err(Error::System("internal error: an extra write does not fit after the written data".into()));
        }
        match fill {
            Fill::Bytes(data) => {
                let mut buf = AlignedBuf::new(data.len().div_ceil(block) * block);
                buf.as_mut_slice()[..data.len()].copy_from_slice(data);
                out.write_all_at(&buf.as_slice()[..data.len()], *off).map_err(|e| Error::WriteFailed { offset: *off, source: e })?;
            }
            Fill::Zero(n) => zero_range(out, *off, *n, block, false)?,
        }
    }
    Ok(())
}

fn verify_extra(out: &File, extra: &[(u64, Fill)], block: usize) -> Result<(), Error> {
    for (off, fill) in extra {
        match fill {
            Fill::Bytes(data) => {
                let mut buf = AlignedBuf::new(data.len().div_ceil(block) * block);
                out.read_exact_at(&mut buf.as_mut_slice()[..data.len()], *off)
                    .map_err(|e| Error::ReadBackFailed { offset: *off, source: e })?;
                if buf.as_slice()[..data.len()] != data[..] {
                    return Err(Error::VerifyMismatch { offset: *off, length: data.len() as u64 });
                }
            }
            Fill::Zero(n) => zero_range(out, *off, *n, block, true)?,
        }
    }
    Ok(())
}

pub(crate) struct PatchReader {
    inner: Box<dyn Read + Send>,
    patches: Vec<(u64, Vec<u8>)>,
    pos: u64,
}

impl PatchReader {
    pub(crate) fn new(inner: Box<dyn Read + Send>, mut patches: Vec<(u64, Vec<u8>)>) -> PatchReader {
        patches.sort_by_key(|p| p.0);
        PatchReader { inner, patches, pos: 0 }
    }
}

impl Read for PatchReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let (lo, hi) = (self.pos, self.pos + n as u64);
        for (off, data) in &self.patches {
            let (a, b) = (*off, off + data.len() as u64);
            if b <= lo || a >= hi {
                continue;
            }
            let s = a.max(lo);
            let e = b.min(hi);
            buf[(s - lo) as usize..(e - lo) as usize].copy_from_slice(&data[(s - a) as usize..(e - a) as usize]);
        }
        self.pos = hi;
        Ok(n)
    }
}

struct Pattern {
    byte: u8,
    left: u64,
}

impl Read for Pattern {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.left) as usize;
        buf[..n].fill(self.byte);
        self.left -= n as u64;
        Ok(n)
    }
}

pub(crate) fn check_pattern(
    dest: &Destination,
    byte: u8,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(), Error> {
    let mut tracker = Tracker::new(on_progress);
    tracker.phase(Phase::Preparing);
    let size = match dest {
        Destination::Device(a) => a.drive().size,
        Destination::File(_) => opts.file_size.ok_or_else(|| Error::System("checking a file for bad blocks needs a size".into()))?,
    };
    let opened = open_target(dest, &[], "a bad block check", Some(size), Some(size), opts, cancel, &mut tracker)?;
    let counter = Counter::default();
    let payload = Payload {
        reader: Box::new(Pattern { byte, left: size }),
        consumed: &counter,
        source_total: size,
        image_total: Some(size),
        tail: None,
        extra: Vec::new(),
    };
    let check = FlashOptions { verify: true, eject: false, ..opts.clone() };
    write_and_finish(opened, dest, payload, &check, cancel, &mut tracker).map(|_| ())
}

pub(crate) fn write_and_finish(
    opened: Opened,
    dest: &Destination,
    payload: Payload<'_>,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    tracker: &mut Tracker<'_>,
) -> Result<Report, Error> {
    let chunk = opts.chunk_size.max(64 << 10).next_power_of_two();
    let Opened { out, capacity, block, device } = opened;
    if chunk % block != 0 {
        return Err(Error::System("chunk size is not a multiple of the block size".into()));
    }
    let plan = Plan { out: &out, capacity, block, chunk, cancel };

    tracker.phase(Phase::Writing);
    let t0 = Instant::now();
    let written =
        write_stream(&plan, payload.reader, payload.consumed, payload.source_total, payload.image_total, tracker)?;
    let tail = payload.tail.filter(|(start, len)| *len > 0 && capacity.is_some_and(|c| start + len <= c));
    if let Some((start, len)) = tail {
        if start < round_up(written.bytes as usize, block) as u64 {
            return Err(Error::System("internal error: the tail wipe overlaps the written data".into()));
        }
        zero_range(&out, start, len, block, false)?;
    }
    if !payload.extra.is_empty() {
        crate::log!("Writing {} extra region(s) after the main data", payload.extra.len());
        write_extra(&out, &payload.extra, written.bytes, capacity, block)?;
    }

    tracker.phase(Phase::Syncing);
    if device.is_some() {
        sys::sync_device(&out)?;
    } else {
        out.sync_all().map_err(|e| Error::io("Flushing the output file failed", e))?;
    }
    let write_secs = t0.elapsed().as_secs_f64();

    let mut verify_secs = None;
    if opts.verify {
        tracker.phase(Phase::Verifying);
        let t1 = Instant::now();
        verify_stream(&plan, &written, tracker)?;
        if let Some((start, len)) = tail {
            zero_range(&out, start, len, block, true)?;
        }
        verify_extra(&out, &payload.extra, block)?;
        verify_secs = Some(t1.elapsed().as_secs_f64());
    }
    drop(plan);
    drop(out);

    let mut ejected = false;
    let mut eject_note = None;
    if let (Some(drive), Destination::Device(approved)) = (&device, dest) {
        if opts.eject && !sys::is_test_disk(drive) {
            tracker.phase(Phase::Ejecting);
            let result = match approved.recheck() {
                Ok(d) if d.same_device(drive) => sys::eject_disk(&d),
                Ok(_) => Err(Error::DriveChanged),
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => ejected = true,
                Err(e) => eject_note = Some(format!("The image was written and verified, but the drive was not ejected: {e}")),
            }
        }
    }
    let mut all = Vec::with_capacity(written.hashes.len() * 16);
    for h in &written.hashes {
        all.extend_from_slice(&h.to_le_bytes());
    }
    tracker.phase(Phase::Done);
    Ok(Report {
        image_bytes: written.bytes,
        write_secs,
        verify_secs,
        digest: xxh3_128(&all),
        ejected,
        eject_note,
        target: dest.label(),
    })
}

pub fn flash(
    image: &ImageInfo,
    dest: &Destination,
    opts: &FlashOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, Error> {
    let mut tracker = Tracker::new(on_progress);
    tracker.phase(Phase::Preparing);
    let name = image.display_name();
    let opened = open_target(dest, &[&image.path], &name, image.image_size, None, opts, cancel, &mut tracker)?;
    let source = image::open(image)?;
    let payload = Payload {
        reader: source.reader,
        consumed: &source.consumed,
        source_total: image.source_total(),
        image_total: image.image_size,
        tail: None,
        extra: Vec::new(),
    };
    write_and_finish(opened, dest, payload, opts, cancel, &mut tracker)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-out/unit");
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    #[test]
    fn verify_reports_the_first_bad_block() {
        let path = scratch("mismatch.img");
        let chunk = 64 << 10;
        let data: Vec<u8> = (0..(5 * chunk + 100)).map(|i| (i * 31 % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let hashes: Vec<u128> = data.chunks(chunk).map(xxh3_128).collect();
        let written = Written { bytes: data.len() as u64, hashes };
        let mut bad = data.clone();
        bad[3 * chunk + 17] ^= 1;
        std::fs::write(&path, &bad).unwrap();
        let f = File::open(&path).unwrap();
        let cancel = AtomicBool::new(false);
        let plan = Plan { out: &f, capacity: None, block: 1, chunk, cancel: &cancel };
        let mut sink = |_: &Progress| {};
        let mut tracker = Tracker::new(&mut sink);
        match verify_stream(&plan, &written, &mut tracker) {
            Err(Error::VerifyMismatch { offset, length }) => {
                assert_eq!(offset, (3 * chunk) as u64);
                assert_eq!(length, chunk as u64);
            }
            other => panic!("expected mismatch, got {other:?}"),
        }
        std::fs::write(&path, &data).unwrap();
        let f = File::open(&path).unwrap();
        let plan = Plan { out: &f, capacity: None, block: 1, chunk, cancel: &cancel };
        verify_stream(&plan, &written, &mut tracker).unwrap();
        let short = Written { bytes: data.len() as u64 + 5, hashes: written.hashes.clone() };
        assert!(verify_stream(&plan, &short, &mut tracker).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn rate_meter_measures_recent_speed() {
        let mut m = RateMeter::new();
        let t = Instant::now();
        m.add(t, 0);
        let r = m.add(t + Duration::from_millis(500), 50_000_000);
        assert!((r - 100_000_000.0).abs() < 1.0);
    }
}
