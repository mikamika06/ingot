use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::Error;

const MSG_WRITE_STREAMS: c_int = 12;
const MSG_SPLIT_BEGIN_PART: c_int = 19;
const MSG_SPLIT_END_PART: c_int = 20;
const MSG_VERIFY_STREAMS: c_int = 29;
const STATUS_CONTINUE: c_int = 0;
const STATUS_ABORT: c_int = 1;
const ERR_ABORTED_BY_PROGRESS: c_int = 76;
const REF_FLAG_GLOB_ENABLE: c_int = 1;
const REF_FLAG_GLOB_ERR_ON_NOMATCH: c_int = 2;

pub const FAT32_PART_SIZE: u64 = 3800 << 20;

type ProgressFn = extern "C" fn(c_int, *mut c_void, *mut c_void) -> c_int;

struct Api {
    global_init: unsafe extern "C" fn(c_int) -> c_int,
    open_wim: unsafe extern "C" fn(*const c_char, c_int, *mut *mut c_void) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
    split: unsafe extern "C" fn(*mut c_void, *const c_char, u64, c_int) -> c_int,
    verify: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    reference: unsafe extern "C" fn(*mut c_void, *const *const c_char, c_uint, c_int, c_int) -> c_int,
    register_progress: unsafe extern "C" fn(*mut c_void, Option<ProgressFn>, *mut c_void),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    version: unsafe extern "C" fn() -> u32,
    path: String,
}

unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os("INGOT_LIBWIM") {
        out.push(PathBuf::from(p));
    }
    let names: &[&str] =
        if cfg!(target_os = "macos") { &["libwim.15.dylib", "libwim.dylib"] } else { &["libwim.so.15", "libwim.so"] };
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        for sub in ["", "../Frameworks", "../lib", "lib"] {
            for n in names {
                out.push(dir.join(sub).join(n));
            }
        }
    }
    if cfg!(target_os = "macos") {
        for prefix in ["/opt/homebrew/opt/wimlib/lib", "/usr/local/opt/wimlib/lib", "/opt/local/lib"] {
            out.push(Path::new(prefix).join("libwim.15.dylib"));
        }
    } else {
        for n in names {
            out.push(PathBuf::from(n));
        }
    }
    out
}

unsafe fn sym<T: Copy>(h: *mut c_void, name: &str) -> Result<T, String> {
    let c = CString::new(name).unwrap();
    let p = unsafe { libc::dlsym(h, c.as_ptr()) };
    if p.is_null() {
        return Err(format!("libwim has no symbol {name}"));
    }
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

fn load() -> Result<&'static Api, Error> {
    let r = API.get_or_init(|| {
        let mut tried = Vec::new();
        for path in candidates() {
            let is_bare = path.components().count() == 1;
            if !is_bare && !path.is_file() {
                continue;
            }
            let Ok(c) = CString::new(path.as_os_str().as_encoded_bytes()) else { continue };
            let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if h.is_null() {
                tried.push(path.display().to_string());
                continue;
            }
            let api = unsafe {
                (|| -> Result<Api, String> {
                    Ok(Api {
                        global_init: sym(h, "wimlib_global_init")?,
                        open_wim: sym(h, "wimlib_open_wim")?,
                        free: sym(h, "wimlib_free")?,
                        split: sym(h, "wimlib_split")?,
                        verify: sym(h, "wimlib_verify_wim")?,
                        reference: sym(h, "wimlib_reference_resource_files")?,
                        register_progress: sym(h, "wimlib_register_progress_function")?,
                        error_string: sym(h, "wimlib_get_error_string")?,
                        version: sym(h, "wimlib_get_version")?,
                        path: path.display().to_string(),
                    })
                })()
            };
            let api = match api {
                Ok(a) => a,
                Err(e) => {
                    tried.push(format!("{} ({e})", path.display()));
                    continue;
                }
            };
            if api_version(&api) >> 20 != 1 || (api_version(&api) >> 10) & 0x3ff < 10 {
                tried.push(format!("{} (version too old)", path.display()));
                continue;
            }
            let rc = unsafe { (api.global_init)(0) };
            if rc != 0 {
                return Err(format!("wimlib could not start: {}", err_text(&api, rc)));
            }
            return Ok(api);
        }
        Err(format!(
            "Windows images need wimlib 1.10 or newer, which was not found{}",
            if tried.is_empty() { String::new() } else { format!(" (tried {})", tried.join(", ")) }
        ))
    });
    r.as_ref().map_err(|e| Error::System(e.clone()))
}

fn api_version(api: &Api) -> u32 {
    unsafe { (api.version)() }
}

fn err_text(api: &Api, rc: c_int) -> String {
    let p = unsafe { (api.error_string)(rc) };
    if p.is_null() {
        return format!("wimlib error {rc}");
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

pub fn available() -> Result<String, Error> {
    let api = load()?;
    let v = api_version(api);
    Ok(format!("wimlib {}.{}.{} ({})", v >> 20, (v >> 10) & 0x3ff, v & 0x3ff, api.path))
}

struct Wim<'a> {
    api: &'a Api,
    ptr: *mut c_void,
}

impl Drop for Wim<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.free)(self.ptr) };
    }
}

struct Ctx<'a> {
    report: &'a mut dyn FnMut(u64, u64),
    cancel: &'a AtomicBool,
    part_size: u64,
    split: Option<(u64, u64)>,
    last: u64,
}

impl Ctx<'_> {
    fn new<'a>(report: &'a mut dyn FnMut(u64, u64), cancel: &'a AtomicBool, part_size: u64) -> Ctx<'a> {
        Ctx { report, cancel, part_size, split: None, last: 0 }
    }

    fn emit(&mut self, done: u64, total: u64) {
        let done = done.min(total).max(self.last);
        self.last = done;
        (self.report)(done, total);
    }
}

extern "C" fn on_progress(msg: c_int, info: *mut c_void, ctx: *mut c_void) -> c_int {
    if ctx.is_null() || info.is_null() {
        return STATUS_CONTINUE;
    }
    let ctx = unsafe { &mut *(ctx as *mut Ctx<'_>) };
    let words = info as *const u64;
    unsafe {
        match msg {
            MSG_SPLIT_BEGIN_PART | MSG_SPLIT_END_PART => {
                let (total, done) = (*words, *words.add(1));
                ctx.split = Some((done, total));
                ctx.emit(done, total);
            }
            MSG_WRITE_STREAMS => {
                let (total, done) = (*words, *words.add(2));
                match ctx.split {
                    Some((base, all)) if total > 0 => {
                        let span = ctx.part_size.min(all.saturating_sub(base));
                        let within = (span as f64 * (done as f64 / total as f64)) as u64;
                        ctx.emit(base + within, all);
                    }
                    Some(_) => {}
                    None => ctx.emit(done, total),
                }
            }
            MSG_VERIFY_STREAMS => ctx.emit(*words.add(4), *words.add(2)),
            _ => {}
        }
    }
    if ctx.cancel.load(Ordering::Relaxed) { STATUS_ABORT } else { STATUS_CONTINUE }
}

fn cpath(p: &Path) -> Result<CString, Error> {
    CString::new(p.as_os_str().as_encoded_bytes()).map_err(|_| Error::System(format!("bad path {}", p.display())))
}

fn check(api: &Api, rc: c_int, what: &str) -> Result<(), Error> {
    match rc {
        0 => Ok(()),
        ERR_ABORTED_BY_PROGRESS => Err(Error::Cancelled),
        _ => Err(Error::Image(format!("{what}: {}", err_text(api, rc)))),
    }
}

fn open<'a>(api: &'a Api, path: &Path) -> Result<Wim<'a>, Error> {
    let c = cpath(path)?;
    let mut ptr = std::ptr::null_mut();
    let rc = unsafe { (api.open_wim)(c.as_ptr(), 0, &mut ptr) };
    check(api, rc, &format!("wimlib could not open {}", path.display()))?;
    Ok(Wim { api, ptr })
}

pub fn split(
    source: &Path,
    first_part: &Path,
    part_size: u64,
    report: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<Vec<PathBuf>, Error> {
    let api = load()?;
    let wim = open(api, source)?;
    let mut ctx = Ctx::new(report, cancel, part_size);
    unsafe { (api.register_progress)(wim.ptr, Some(on_progress), &mut ctx as *mut Ctx<'_> as *mut c_void) };
    let out = cpath(first_part)?;
    let rc = unsafe { (api.split)(wim.ptr, out.as_ptr(), part_size, 0) };
    check(api, rc, "Splitting install.wim failed")?;
    drop(wim);
    parts_of(first_part)
}

pub fn parts_of(first_part: &Path) -> Result<Vec<PathBuf>, Error> {
    let stem = first_part.file_stem().and_then(|s| s.to_str()).unwrap_or("install").to_string();
    let ext = first_part.extension().and_then(|s| s.to_str()).unwrap_or("swm").to_string();
    let dir = first_part.parent().unwrap_or(Path::new("."));
    let mut parts = vec![first_part.to_path_buf()];
    for n in 2.. {
        let p = dir.join(format!("{stem}{n}.{ext}"));
        if !p.is_file() {
            break;
        }
        parts.push(p);
    }
    Ok(parts)
}

pub fn verify_split(first_part: &Path, report: &mut dyn FnMut(u64, u64), cancel: &AtomicBool) -> Result<(), Error> {
    let api = load()?;
    let wim = open(api, first_part)?;
    let parts = parts_of(first_part)?;
    if parts.len() > 1 {
        let stem = first_part.file_stem().and_then(|s| s.to_str()).unwrap_or("install");
        let ext = first_part.extension().and_then(|s| s.to_str()).unwrap_or("swm");
        let glob = first_part.with_file_name(format!("{stem}*.{ext}"));
        let g = cpath(&glob)?;
        let globs = [g.as_ptr()];
        let rc = unsafe { (api.reference)(wim.ptr, globs.as_ptr(), 1, REF_FLAG_GLOB_ENABLE | REF_FLAG_GLOB_ERR_ON_NOMATCH, 0) };
        check(api, rc, "wimlib could not open the other parts")?;
    }
    let mut ctx = Ctx::new(report, cancel, 0);
    unsafe { (api.register_progress)(wim.ptr, Some(on_progress), &mut ctx as *mut Ctx<'_> as *mut c_void) };
    let rc = unsafe { (api.verify)(wim.ptr, 0) };
    check(api, rc, "The split Windows image failed verification")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(ctx: &mut Ctx<'_>, msg: c_int, words: [u64; 9]) {
        let mut w = words;
        on_progress(msg, w.as_mut_ptr() as *mut c_void, ctx as *mut Ctx<'_> as *mut c_void);
    }

    #[test]
    fn split_progress_only_moves_forward() {
        let cancel = AtomicBool::new(false);
        let mut seen: Vec<(u64, u64)> = Vec::new();
        let mut report = |d: u64, t: u64| seen.push((d, t));
        let gib = 1u64 << 30;
        let mut ctx = Ctx::new(&mut report, &cancel, 4 * gib);
        send(&mut ctx, MSG_SPLIT_BEGIN_PART, [8 * gib, 0, 0, 0, 0, 0, 0, 0, 0]);
        for k in 0..=10 {
            send(&mut ctx, MSG_WRITE_STREAMS, [4 * gib, 0, 4 * gib * k / 10, 0, 0, 0, 0, 0, 0]);
        }
        send(&mut ctx, MSG_SPLIT_END_PART, [8 * gib, 4 * gib, 0, 0, 0, 0, 0, 0, 0]);
        send(&mut ctx, MSG_SPLIT_BEGIN_PART, [8 * gib, 4 * gib, 0, 0, 0, 0, 0, 0, 0]);
        for k in 0..=10 {
            send(&mut ctx, MSG_WRITE_STREAMS, [8 * gib, 0, 8 * gib * k / 10, 0, 0, 0, 0, 0, 0]);
        }
        send(&mut ctx, MSG_SPLIT_END_PART, [8 * gib, 8 * gib, 0, 0, 0, 0, 0, 0, 0]);
        drop(ctx);
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "{seen:?}");
        assert!(seen.iter().all(|(d, t)| *t == 8 * gib && d <= t));
        assert_eq!(seen.last(), Some(&(8 * gib, 8 * gib)));
        assert!(seen.iter().any(|(d, _)| *d > 2 * gib && *d < 4 * gib));
    }
}
