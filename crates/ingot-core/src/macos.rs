use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};

use plist::Value;

use crate::error::Error;
use crate::flash::AuthMode;
use crate::guard::{self, Drive, Policy, SystemContext, Verdict};

const DISKUTIL: &str = "/usr/sbin/diskutil";
const HDIUTIL: &str = "/usr/bin/hdiutil";
pub(crate) const AUTHOPEN: &str = "/usr/libexec/authopen";

const DKIOCGETBLOCKSIZE: libc::c_ulong = 0x4004_6418;
const DKIOCGETBLOCKCOUNT: libc::c_ulong = 0x4008_6419;
const DKIOCSYNCHRONIZECACHE: libc::c_ulong = 0x2000_6416;

fn run_tool(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !out.status.success() {
        let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if let Ok(v) = guard::parse_plist(&out.stdout) {
            if let Some(m) = v.as_dictionary().and_then(|d| d.get("ErrorMessage")).and_then(Value::as_string) {
                msg = m.to_string();
            }
        }
        if msg.is_empty() {
            msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        return Err(format!("{} {} failed: {msg}", program, args.join(" ")));
    }
    Ok(out.stdout)
}

fn diskutil_plist(args: &[&str]) -> Result<Value, String> {
    let bytes = run_tool(DISKUTIL, args)?;
    guard::parse_plist(&bytes)
}

pub(crate) fn disk_info_raw(id: &str) -> Result<Vec<u8>, String> {
    run_tool(DISKUTIL, &["info", "-plist", &format!("/dev/{id}")])
}

fn cstr_field(raw: &[c_char]) -> String {
    let bytes: Vec<u8> = raw.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn mounted_filesystems() -> Result<Vec<(String, String)>, String> {
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(format!("getfsstat failed: {}", io::Error::last_os_error()));
    }
    let cap = count as usize + 16;
    let mut buf: Vec<libc::statfs> = Vec::with_capacity(cap);
    let bytes = (cap * std::mem::size_of::<libc::statfs>()) as c_int;
    let got = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    if got < 0 {
        return Err(format!("getfsstat failed: {}", io::Error::last_os_error()));
    }
    unsafe { buf.set_len(got as usize) };
    Ok(buf.iter().map(|s| (cstr_field(&s.f_mntfromname), cstr_field(&s.f_mntonname))).collect())
}

pub(crate) fn mount_of(path: &Path) -> Option<(String, String)> {
    let c = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((cstr_field(&st.f_mntfromname), cstr_field(&st.f_mntonname)))
}

pub(crate) fn mount_source_of(path: &Path) -> Option<String> {
    mount_of(path).map(|(from, _)| from)
}

#[derive(Default)]
pub(crate) struct TestDisks {
    pub ram: BTreeMap<String, u32>,
    pub files: BTreeMap<String, u32>,
}

fn test_disks() -> Result<TestDisks, String> {
    let bytes = run_tool(HDIUTIL, &["info", "-plist"])?;
    let v = guard::parse_plist(&bytes)?;
    let mut out = TestDisks::default();
    let images = v
        .as_dictionary()
        .and_then(|d| d.get("images"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for img in images {
        let Some(d) = img.as_dictionary() else { continue };
        let path = d.get("image-path").and_then(Value::as_string).unwrap_or("");
        let Some(owner) = d.get("owner-uid").and_then(Value::as_unsigned_integer) else { continue };
        let ram = path.starts_with("ram://");
        let file = !ram
            && path.starts_with('/')
            && d.get("writeable").and_then(Value::as_boolean) == Some(true)
            && d.get("image-encrypted").and_then(Value::as_boolean) == Some(false)
            && d.get("image-type").and_then(Value::as_string) == Some("read/write")
            && std::fs::symlink_metadata(path).is_ok_and(|m| {
                use std::os::unix::fs::MetadataExt;
                m.file_type().is_file() && m.uid() as u64 == owner
            });
        if !ram && !file {
            continue;
        }
        let entities = d.get("system-entities").and_then(Value::as_array).cloned().unwrap_or_default();
        for e in entities {
            let Some(dev) = e.as_dictionary().and_then(|x| x.get("dev-entry")).and_then(Value::as_string) else {
                continue;
            };
            if let Some(w) = guard::whole_of(dev) {
                if format!("/dev/{w}") == dev {
                    if ram {
                        out.ram.insert(w, owner as u32);
                    } else {
                        out.files.insert(w, owner as u32);
                    }
                }
            }
        }
    }
    Ok(out)
}

pub(crate) struct Snapshot {
    pub ctx: SystemContext,
    pub whole_disks: Vec<String>,
}

pub(crate) struct Anchor {
    pub label: String,
    pub from: Option<String>,
}

pub(crate) fn device_of_mount_source(from: &str) -> Option<String> {
    let dev = match from.rfind('@') {
        Some(i) => &from[i + 1..],
        None => from,
    };
    dev.strip_prefix("/dev/").map(str::to_string)
}

fn home_dirs() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            let dir = CStr::from_ptr((*pw).pw_dir);
            out.push(std::path::PathBuf::from(std::ffi::OsStr::from_encoded_bytes_unchecked(dir.to_bytes())));
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        let h = std::path::PathBuf::from(h);
        if !out.contains(&h) {
            out.push(h);
        }
    }
    out
}

pub(crate) fn snapshot(policy: Policy) -> Result<Snapshot, String> {
    let mut last = Err("the disk list kept changing while it was read".to_string());
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(250 * attempt));
        }
        let (result, before) = snapshot_once(policy);
        let after = diskutil_plist(&["list", "-plist"]).ok().map(|v| disk_set(&v));
        if before.is_some() && before == after {
            return result;
        }
        last = result.and(Err("the disk list changed while it was read".to_string()));
    }
    last
}

fn disk_set(list: &Value) -> Vec<String> {
    let mut all: Vec<String> = list
        .as_dictionary()
        .and_then(|d| d.get("AllDisks"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_string().map(str::to_string)).collect())
        .unwrap_or_default();
    all.sort();
    all
}

fn snapshot_once(policy: Policy) -> (Result<Snapshot, String>, Option<Vec<String>>) {
    let (list, root, rams) = std::thread::scope(|s| {
        let a = s.spawn(|| diskutil_plist(&["list", "-plist"]));
        let b = s.spawn(|| diskutil_plist(&["info", "-plist", "/"]));
        let c = s.spawn(|| if policy.allow_ram_disks { test_disks() } else { Ok(TestDisks::default()) });
        (
            a.join().unwrap_or_else(|_| Err("diskutil list panicked".into())),
            b.join().unwrap_or_else(|_| Err("diskutil info panicked".into())),
            c.join().unwrap_or_else(|_| Err("hdiutil info panicked".into())),
        )
    });
    let mut anchors: Vec<Anchor> = vec![
        Anchor { label: "the running macOS system (/)".into(), from: mount_source_of(Path::new("/")) },
        Anchor { label: "the macOS data volume".into(), from: mount_source_of(Path::new("/System/Volumes/Data")) },
    ];
    for h in home_dirs() {
        anchors.push(Anchor { label: "your home folder".into(), from: mount_source_of(&h) });
    }
    if let Ok(exe) = std::env::current_exe() {
        anchors.push(Anchor { label: "this program".into(), from: mount_source_of(&exe) });
    }
    let before = list.as_ref().ok().map(disk_set);
    let result = (|| build_snapshot(&list?, &root?, &mounted_filesystems()?, &anchors, rams?, unsafe { libc::getuid() }))();
    (result, before)
}

pub(crate) fn build_snapshot(
    list: &Value,
    root: &Value,
    mounts: &[(String, String)],
    anchors: &[Anchor],
    tests: TestDisks,
    uid: u32,
) -> Result<Snapshot, String> {
    let ld = list.as_dictionary().ok_or("diskutil list: not a dictionary")?;
    let whole_disks: Vec<String> = ld
        .get("WholeDisks")
        .and_then(Value::as_array)
        .ok_or("diskutil list: no WholeDisks")?
        .iter()
        .filter_map(|v| v.as_string().map(str::to_string))
        .collect();
    let all = ld
        .get("AllDisksAndPartitions")
        .and_then(Value::as_array)
        .ok_or("diskutil list: no AllDisksAndPartitions")?;

    let mut protected: BTreeMap<String, String> = BTreeMap::new();
    let mut child_to_whole: BTreeMap<String, String> = BTreeMap::new();
    let mut stores: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut volumes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    fn protect(map: &mut BTreeMap<String, String>, id: &str, why: String) -> bool {
        if map.contains_key(id) {
            return false;
        }
        map.insert(id.to_string(), why);
        true
    }
    fn add_volume(volumes: &mut BTreeMap<String, Vec<String>>, id: &str, mp: &str) {
        let list = volumes.entry(id.to_string()).or_default();
        if !list.iter().any(|m| m == mp) {
            list.push(mp.to_string());
        }
    }

    for disk in all {
        let Some(d) = disk.as_dictionary() else { return Err("diskutil list: bad entry".into()) };
        let Some(id) = d.get("DeviceIdentifier").and_then(Value::as_string) else {
            return Err("diskutil list: entry without identifier".into());
        };
        let id = id.to_string();
        child_to_whole.insert(id.clone(), id.clone());
        let mut members: Vec<&plist::Dictionary> = vec![d];
        for key in ["Partitions", "APFSVolumes"] {
            if let Some(arr) = d.get(key).and_then(Value::as_array) {
                members.extend(arr.iter().filter_map(Value::as_dictionary));
            }
        }
        for m in members {
            if let Some(pid) = m.get("DeviceIdentifier").and_then(Value::as_string) {
                child_to_whole.insert(pid.to_string(), id.clone());
            }
            if m.get("OSInternal").and_then(Value::as_boolean) == Some(true) {
                protect(&mut protected, &id, "it holds macOS internal system volumes".into());
            }
            if let Some(mp) = m.get("MountPoint").and_then(Value::as_string) {
                if !mp.is_empty() {
                    if guard::is_system_mount(mp) {
                        protect(&mut protected, &id, format!("it holds a system volume mounted at {mp}"));
                    }
                    add_volume(&mut volumes, &id, mp);
                }
            }
        }
        if let Some(arr) = d.get("APFSPhysicalStores").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_dictionary) {
                if let Some(sid) = s.get("DeviceIdentifier").and_then(Value::as_string) {
                    stores.entry(id.clone()).or_default().push(sid.to_string());
                }
            }
        }
    }

    let resolve = |dev: &str| -> Option<String> { child_to_whole.get(dev).cloned().or_else(|| guard::whole_of(dev)) };

    for (from, on) in mounts {
        let Some(dev) = device_of_mount_source(from) else { continue };
        let Some(w) = resolve(&dev) else {
            return Err(format!("cannot tell which disk holds the mount {from} on {on}"));
        };
        if guard::is_system_mount(on) {
            protect(&mut protected, &w, format!("it holds a system volume mounted at {on}"));
        }
        add_volume(&mut volumes, &w, on);
    }

    let mut root_by_statfs: Option<String> = None;
    for (i, a) in anchors.iter().enumerate() {
        let dev = a.from.as_deref().and_then(device_of_mount_source);
        let Some(dev) = dev else {
            if i == 0 {
                return Err(format!("cannot find the device that holds / ({:?})", a.from));
            }
            continue;
        };
        let Some(w) = resolve(&dev) else {
            return Err(format!("cannot tell which disk holds {}", a.label));
        };
        if i == 0 {
            root_by_statfs = Some(w.clone());
        }
        protected.insert(w, format!("it holds {}", a.label));
    }
    if root_by_statfs.is_none() {
        return Err("cannot find the device that holds /".into());
    }

    let rd = root.as_dictionary().ok_or("diskutil info /: not a dictionary")?;
    if rd.get("BusProtocol").and_then(Value::as_string) == Some("Disk Image") {
        return Err("macOS is running from a disk image; Ingot cannot tell which drive holds it".into());
    }
    let root_parent = rd
        .get("ParentWholeDisk")
        .and_then(Value::as_string)
        .ok_or("diskutil info /: no ParentWholeDisk")?
        .to_string();
    protected.insert(root_parent.clone(), "it holds the running macOS system (/)".into());
    let mut root_stores: Vec<String> = Vec::new();
    if let Some(arr) = rd.get("APFSPhysicalStores").and_then(Value::as_array) {
        for s in arr.iter().filter_map(Value::as_dictionary) {
            if let Some(sid) = s.get("APFSPhysicalStore").and_then(Value::as_string) {
                root_stores.push(sid.to_string());
            }
        }
    }
    root_stores.extend(stores.get(&root_parent).cloned().unwrap_or_default());
    let root_is_container = rd.contains_key("APFSContainerReference") || stores.contains_key(&root_parent);
    if root_is_container && root_stores.is_empty() {
        return Err("cannot find the physical disk under the running system".into());
    }
    for sid in &root_stores {
        match resolve(sid) {
            Some(w) => {
                protected.insert(w, format!("it is the physical disk under the running system (store {sid})"));
            }
            None => return Err(format!("cannot resolve APFS physical store {sid}")),
        }
    }

    loop {
        let mut changed = false;
        for (w, ss) in &stores {
            if !protected.contains_key(w) {
                continue;
            }
            for s in ss {
                let Some(pw) = resolve(s) else {
                    return Err(format!("cannot resolve APFS physical store {s}"));
                };
                if protect(&mut protected, &pw, format!("it is the physical store {s} of protected container {w}")) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    for (container, ss) in &stores {
        let mounted = volumes.get(container).cloned().unwrap_or_default();
        for s in ss {
            let Some(pw) = resolve(s) else { continue };
            if &pw == container {
                continue;
            }
            for mp in &mounted {
                add_volume(&mut volumes, &pw, mp);
            }
        }
    }

    for w in protected.keys() {
        if !whole_disks.contains(w) && !child_to_whole.contains_key(w) {
            return Err(format!("protected disk {w} is not in the disk list"));
        }
    }

    Ok(Snapshot {
        ctx: SystemContext { protected, ram_disks: tests.ram, image_disks: tests.files, uid, volumes },
        whole_disks,
    })
}

fn verdict_for(id: &str, snap: &Snapshot, policy: Policy) -> Verdict {
    let raw = match disk_info_raw(id) {
        Ok(r) => r,
        Err(e) => {
            let mut reasons = vec![format!("macOS does not know this disk ({e})")];
            if let Some(why) = snap.ctx.protected.get(id) {
                reasons.insert(0, why.clone());
            }
            return Verdict::Refused(guard::Refusal { device: format!("/dev/{id}"), reasons });
        }
    };
    match guard::facts_from_plist(&raw) {
        Ok(facts) => guard::evaluate(id, &facts, &snap.ctx, policy),
        Err(e) => Verdict::refused(&format!("/dev/{id}"), format!("cannot read disk information ({e})")),
    }
}

pub(crate) fn check(device: &str, policy: Policy) -> Verdict {
    let id = match guard::parse_whole_id(device) {
        Ok(id) => id,
        Err(reason) => return Verdict::refused(device, reason),
    };
    match snapshot(policy) {
        Ok(snap) => verdict_for(&id, &snap, policy),
        Err(e) => Verdict::refused(device, format!("cannot determine which disks hold the system ({e})")),
    }
}

pub(crate) fn list(policy: Policy) -> Result<Vec<Drive>, Error> {
    let snap = snapshot(policy).map_err(|e| Error::System(format!("Cannot list drives: {e}")))?;
    let candidates: Vec<&String> =
        snap.whole_disks.iter().filter(|w| !snap.ctx.protected.contains_key(*w)).collect();
    let verdicts: Vec<Verdict> = std::thread::scope(|s| {
        let handles: Vec<_> = candidates.iter().map(|id| s.spawn(|| verdict_for(id, &snap, policy))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut drives: Vec<Drive> = verdicts
        .into_iter()
        .filter_map(|v| match v {
            Verdict::Allowed(d) => Some(d),
            Verdict::Refused(_) => None,
        })
        .collect();
    drives.sort_by_key(|d| d.id.trim_start_matches("disk").parse::<u64>().unwrap_or(u64::MAX));
    Ok(drives)
}

pub(crate) fn unmount_disk(drive: &Drive) -> Result<(), Error> {
    run_tool(DISKUTIL, &["unmountDisk", &drive.node])
        .map(|_| ())
        .map_err(|e| Error::System(format!("Could not unmount the volumes on {}: {e}. Close any app using the drive and try again.", drive.name)))
}

pub(crate) fn eject_disk(drive: &Drive) -> Result<(), Error> {
    run_tool(DISKUTIL, &["eject", &drive.node]).map(|_| ()).map_err(Error::System)
}

pub(crate) fn open_raw(drive: &Drive, auth: AuthMode, prompt: &str) -> Result<File, Error> {
    let path = drive.raw_node.as_str();
    let direct = || OpenOptions::new().read(true).write(true).open(path);
    let file = match auth {
        AuthMode::Always => authorized_open(path, prompt)?,
        AuthMode::Never => direct().map_err(|e| Error::io(format!("Cannot open {path}"), e))?,
        AuthMode::Auto => match direct() {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => authorized_open(path, prompt)?,
            Err(e) => return Err(Error::io(format!("Cannot open {path}"), e)),
        },
    };
    check_opened(&file, drive)?;
    Ok(file)
}

fn check_opened(file: &File, drive: &Drive) -> Result<(), Error> {
    let meta = file.metadata().map_err(|e| Error::io("Cannot inspect the opened drive", e))?;
    if !meta.file_type().is_char_device() {
        return Err(Error::System("The opened drive is not a raw device. Nothing was written.".into()));
    }
    let expected = std::fs::metadata(&drive.raw_node).map_err(|e| Error::io("Cannot inspect the drive", e))?;
    if expected.rdev() != meta.rdev() {
        return Err(Error::DriveChanged);
    }
    let fd = file.as_raw_fd();
    let mut bs: u32 = 0;
    let mut count: u64 = 0;
    let r1 = unsafe { libc::ioctl(fd, DKIOCGETBLOCKSIZE, &mut bs as *mut u32) };
    let r2 = unsafe { libc::ioctl(fd, DKIOCGETBLOCKCOUNT, &mut count as *mut u64) };
    if r1 != 0 || r2 != 0 {
        return Err(Error::System(format!(
            "Cannot read the drive geometry: {}. Nothing was written.",
            io::Error::last_os_error()
        )));
    }
    if u64::from(bs) != drive.block_size || count.checked_mul(u64::from(bs)) != Some(drive.size) {
        return Err(Error::DriveChanged);
    }
    Ok(())
}

pub(crate) fn sync_device(file: &File) -> Result<(), Error> {
    let r = unsafe { libc::ioctl(file.as_raw_fd(), DKIOCSYNCHRONIZECACHE) };
    if r != 0 {
        let e = io::Error::last_os_error();
        let unsupported = matches!(e.raw_os_error(), Some(libc::ENOTTY) | Some(libc::ENOTSUP) | Some(libc::EINVAL));
        if !unsupported {
            return Err(Error::io("Flushing the drive's write cache failed", e));
        }
    }
    Ok(())
}

pub(crate) fn set_nocache(file: &File) {
    unsafe {
        libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1);
    }
}

fn authorized_open(path: &str, prompt: &str) -> Result<File, Error> {
    let auth = Authorization::preauthorize(&format!("sys.openfile.readwrite.{path}"), prompt)?;
    let form = auth.external_form()?;
    let fd = authopen_fd(Path::new(AUTHOPEN), path, Some(&form)).map_err(|e| Error::Auth(e.to_string()))?;
    drop(auth);
    Ok(File::from(fd))
}

pub(crate) fn authopen_fd(program: &Path, path: &str, ext_form: Option<&[u8; 32]>) -> io::Result<OwnedFd> {
    let (parent, child) = UnixStream::pair()?;
    let mut child_proc = {
        let mut cmd = Command::new(program);
        cmd.arg("-stdoutpipe");
        if ext_form.is_some() {
            cmd.arg("-extauth");
        }
        cmd.arg("-o").arg(libc::O_RDWR.to_string()).arg(path);
        cmd.stdout(Stdio::from(OwnedFd::from(child)));
        cmd.stdin(if ext_form.is_some() { Stdio::piped() } else { Stdio::null() });
        cmd.stderr(Stdio::piped());
        cmd.spawn()?
    };
    if let Some(form) = ext_form {
        if let Some(mut stdin) = child_proc.stdin.take() {
            stdin.write_all(form)?;
        }
    }
    let received = recv_fd(&parent);
    drop(parent);
    let mut err_text = String::new();
    if let Some(mut e) = child_proc.stderr.take() {
        let _ = e.read_to_string(&mut err_text);
    }
    let status = child_proc.wait()?;
    match received {
        Ok(Some(fd)) if status.success() => Ok(fd),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("authopen did not open the device ({status}{})", if err_text.trim().is_empty() { String::new() } else { format!(": {}", err_text.trim()) }),
        )),
        Err(e) => Err(e),
    }
}

fn recv_fd(sock: &UnixStream) -> io::Result<Option<OwnedFd>> {
    let mut data = [0u8; 256];
    let mut iov = libc::iovec { iov_base: data.as_mut_ptr() as *mut c_void, iov_len: data.len() };
    let mut control = [0u64; 16];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr() as *mut c_void;
    msg.msg_controllen = std::mem::size_of_val(&control) as libc::socklen_t;
    let n = loop {
        let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, 0) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        break n;
    };
    if n == 0 && msg.msg_controllen == 0 {
        return Ok(None);
    }
    let truncated = msg.msg_flags & libc::MSG_CTRUNC != 0;
    let mut found: Option<OwnedFd> = None;
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let Some(data_len) = ((*cmsg).cmsg_len as usize).checked_sub(libc::CMSG_LEN(0) as usize) else {
                    break;
                };
                let count = data_len / std::mem::size_of::<c_int>();
                let base = libc::CMSG_DATA(cmsg) as *const c_int;
                for i in 0..count {
                    let fd = std::ptr::read_unaligned(base.add(i));
                    if fd < 0 {
                        continue;
                    }
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    let owned = OwnedFd::from_raw_fd(fd);
                    if found.is_none() {
                        found = Some(owned);
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    if truncated {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "authopen sent a truncated control message"));
    }
    Ok(found)
}

#[repr(C)]
struct AuthorizationItem {
    name: *const c_char,
    value_length: usize,
    value: *mut c_void,
    flags: u32,
}

#[repr(C)]
struct AuthorizationItemSet {
    count: u32,
    items: *mut AuthorizationItem,
}

#[repr(C)]
struct AuthorizationExternalForm {
    bytes: [u8; 32],
}

type AuthorizationRef = *mut c_void;

const K_AUTH_FLAG_INTERACTION_ALLOWED: u32 = 1 << 0;
const K_AUTH_FLAG_EXTEND_RIGHTS: u32 = 1 << 1;
const K_AUTH_FLAG_PREAUTHORIZE: u32 = 1 << 4;
const ERR_AUTH_CANCELED: i32 = -60006;
const ERR_AUTH_DENIED: i32 = -60005;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn AuthorizationCreate(
        rights: *const AuthorizationItemSet,
        environment: *const AuthorizationItemSet,
        flags: u32,
        authorization: *mut AuthorizationRef,
    ) -> i32;
    fn AuthorizationMakeExternalForm(authorization: AuthorizationRef, ext: *mut AuthorizationExternalForm) -> i32;
    fn AuthorizationFree(authorization: AuthorizationRef, flags: u32) -> i32;
}

struct Authorization(AuthorizationRef);

impl Drop for Authorization {
    fn drop(&mut self) {
        unsafe { AuthorizationFree(self.0, 0) };
    }
}

impl Authorization {
    fn preauthorize(right: &str, prompt: &str) -> Result<Authorization, Error> {
        let right_c = CString::new(right).map_err(|_| Error::Auth("bad device path".into()))?;
        let prompt_key: &CStr = c"prompt";
        let mut prompt_bytes = prompt.as_bytes().to_vec();
        let mut item = AuthorizationItem { name: right_c.as_ptr(), value_length: 0, value: std::ptr::null_mut(), flags: 0 };
        let rights = AuthorizationItemSet { count: 1, items: &mut item };
        let mut env_item = AuthorizationItem {
            name: prompt_key.as_ptr(),
            value_length: prompt_bytes.len(),
            value: prompt_bytes.as_mut_ptr() as *mut c_void,
            flags: 0,
        };
        let env = AuthorizationItemSet { count: 1, items: &mut env_item };
        let mut raw: AuthorizationRef = std::ptr::null_mut();
        let flags = K_AUTH_FLAG_INTERACTION_ALLOWED | K_AUTH_FLAG_EXTEND_RIGHTS | K_AUTH_FLAG_PREAUTHORIZE;
        let status = unsafe { AuthorizationCreate(&rights, &env, flags, &mut raw) };
        let holder = if raw.is_null() { None } else { Some(Authorization(raw)) };
        match status {
            0 => holder.ok_or_else(|| Error::Auth("no authorization returned".into())),
            ERR_AUTH_CANCELED => Err(Error::AuthCancelled),
            ERR_AUTH_DENIED => Err(Error::Auth("denied".into())),
            other => Err(Error::Auth(format!("error {other}"))),
        }
    }

    fn external_form(&self) -> Result<[u8; 32], Error> {
        let mut form = AuthorizationExternalForm { bytes: [0; 32] };
        let st = unsafe { AuthorizationMakeExternalForm(self.0, &mut form) };
        if st != 0 {
            return Err(Error::Auth(format!("cannot pass the authorization to authopen (error {st})")));
        }
        Ok(form.bytes)
    }
}

pub(crate) fn is_test_disk(drive: &Drive) -> bool {
    drive.kind.is_test_disk()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileExt;

    fn fake() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_authopen.py")
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-out/unit");
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    fn fake_program() -> std::path::PathBuf {
        let wrapper = scratch("fake-authopen.sh");
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec /usr/bin/python3 -I {} \"$@\"\n", fake().display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        wrapper
    }

    #[test]
    fn authopen_protocol_passes_a_writable_descriptor() {
        let target = scratch("authopen-target.bin");
        std::fs::write(&target, vec![0u8; 4096]).unwrap();
        let program = fake_program();
        for form in [None, Some([7u8; 32])] {
            let fd = authopen_fd(&program, target.to_str().unwrap(), form.as_ref()).unwrap();
            let f = File::from(fd);
            f.write_all_at(b"ingot", 100).unwrap();
            let mut back = [0u8; 5];
            f.read_exact_at(&mut back, 100).unwrap();
            assert_eq!(&back, b"ingot");
        }
        assert_eq!(&std::fs::read(&target).unwrap()[100..105], b"ingot");
    }

    #[test]
    fn authopen_failure_is_an_error() {
        let target = scratch("deny-target.bin");
        std::fs::write(&target, b"x").unwrap();
        let err = authopen_fd(&fake_program(), target.to_str().unwrap(), None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("denied"), "{err}");
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    fn load(name: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        guard::parse_plist(&std::fs::read(path).unwrap()).unwrap()
    }

    fn mounts() -> Vec<(String, String)> {
        [
            ("com.apple.os.update-ABCDEF@/dev/disk5s1s1", "/"),
            ("devfs", "/dev"),
            ("/dev/disk5s5", "/System/Volumes/Data"),
            ("/dev/disk5s2", "/System/Volumes/Preboot"),
            ("/dev/disk3s1", "/Volumes/Macintosh HD"),
            ("/dev/disk6s1", "/Volumes/UNTITLED"),
            ("/dev/disk8s1", "/Volumes/Stick"),
            ("map auto_home", "/System/Volumes/Data/home"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
    }

    fn anchors() -> Vec<Anchor> {
        vec![
            Anchor { label: "/".into(), from: Some("com.apple.os.update-ABCDEF@/dev/disk5s1s1".into()) },
            Anchor { label: "data".into(), from: Some("/dev/disk5s5".into()) },
            Anchor { label: "home".into(), from: Some("/dev/disk5s5".into()) },
        ]
    }

    fn external_ssd_facts(id: &str) -> guard::DiskFacts {
        let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/usb-stick-disk6.synthetic.plist")).unwrap();
        let mut f = guard::facts_from_plist(&bytes).unwrap();
        f.identifier = Some(id.into());
        f.device_node = Some(format!("/dev/{id}"));
        f.parent_whole_disk = Some(id.into());
        f.removable = Some(false);
        f.removable_media = Some(false);
        f.size = Some(1_000_204_886_016);
        f
    }

    #[test]
    fn booting_from_an_external_disk_protects_it() {
        let snap = build_snapshot(
            &load("extboot-list.synthetic.plist"),
            &load("extboot-root.synthetic.plist"),
            &mounts(),
            &anchors(),
            TestDisks::default(),
            501,
        )
        .unwrap();
        for id in ["disk4", "disk5", "disk1", "disk0"] {
            assert!(snap.ctx.protected.contains_key(id), "{id} must be protected: {:?}", snap.ctx.protected);
        }
        for id in ["disk6", "disk7", "disk8", "disk3"] {
            assert!(!snap.ctx.protected.contains_key(id), "{id} is not the boot disk: {:?}", snap.ctx.protected);
        }
        let v = guard::evaluate("disk4", &external_ssd_facts("disk4"), &snap.ctx, Policy::default());
        assert!(!v.is_allowed(), "external boot disk allowed: {v:?}");
        let v = guard::evaluate("disk6", &external_ssd_facts("disk6"), &snap.ctx, Policy::default());
        assert!(v.is_allowed(), "plain external disk refused: {v:?}");
        assert_eq!(snap.ctx.volumes.get("disk7").cloned().unwrap_or_default(), vec!["/Volumes/Stick".to_string()]);
        assert_eq!(snap.ctx.volumes.get("disk6").cloned().unwrap_or_default(), vec!["/Volumes/UNTITLED".to_string()]);
    }

    #[test]
    fn unresolvable_or_missing_facts_refuse_everything() {
        let list = load("extboot-list.synthetic.plist");
        let root = load("extboot-root.synthetic.plist");
        let mut image_root = root.clone();
        image_root.as_dictionary_mut().unwrap().insert("BusProtocol".into(), Value::String("Disk Image".into()));
        assert!(build_snapshot(&list, &image_root, &mounts(), &anchors(), TestDisks::default(), 501).is_err());

        let mut storeless_root = root.clone();
        storeless_root.as_dictionary_mut().unwrap().remove("APFSPhysicalStores");
        let mut storeless_list = list.clone();
        for d in storeless_list.as_dictionary_mut().unwrap().get_mut("AllDisksAndPartitions").unwrap().as_array_mut().unwrap() {
            let d = d.as_dictionary_mut().unwrap();
            if d.get("DeviceIdentifier").and_then(Value::as_string) == Some("disk5") {
                d.remove("APFSPhysicalStores");
            }
        }
        assert!(build_snapshot(&storeless_list, &storeless_root, &mounts(), &anchors(), TestDisks::default(), 501).is_err());

        let mut odd = mounts();
        odd.push(("/dev/vn9".into(), "/Volumes/odd".into()));
        assert!(build_snapshot(&list, &root, &odd, &anchors(), TestDisks::default(), 501).is_err());

        let mut no_root = anchors();
        no_root[0].from = None;
        assert!(build_snapshot(&list, &root, &mounts(), &no_root, TestDisks::default(), 501).is_err());
    }

    #[test]
    fn this_macs_snapshot_protects_the_boot_disks() {
        let snap = snapshot(Policy::default()).unwrap();
        let root = mount_source_of(Path::new("/")).and_then(|f| device_of_mount_source(&f)).unwrap();
        let w = guard::whole_of(&root).unwrap();
        assert!(snap.ctx.protected.contains_key(&w));
        assert!(snap.ctx.protected.len() >= 2, "{:?}", snap.ctx.protected);
    }
}
