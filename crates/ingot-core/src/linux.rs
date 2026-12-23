use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::dbus::{self, CallError};
use crate::error::Error;
use crate::flash::AuthMode;
use crate::guard::{Drive, DriveKind, Fingerprint, LARGE_DRIVE_BYTES, Policy, Refusal, Verdict};

const LSBLK_COLUMNS: &str = "NAME,KNAME,MAJ:MIN,TYPE,SIZE,RM,HOTPLUG,RO,TRAN,VENDOR,MODEL,SERIAL,LOG-SEC,FSTYPE,UUID,LABEL,PKNAME";
const LSBLK: [&str; 3] = ["/usr/bin/lsblk", "/bin/lsblk", "/run/current-system/sw/bin/lsblk"];
const UMOUNT: [&str; 5] =
    ["/usr/bin/umount", "/bin/umount", "/usr/sbin/umount", "/sbin/umount", "/run/current-system/sw/bin/umount"];
const UDISKSCTL: [&str; 2] = ["/usr/bin/udisksctl", "/run/current-system/sw/bin/udisksctl"];
const EJECT: [&str; 3] = ["/usr/bin/eject", "/bin/eject", "/run/current-system/sw/bin/eject"];
const UDEVADM: [&str; 3] = ["/usr/bin/udevadm", "/bin/udevadm", "/run/current-system/sw/bin/udevadm"];

const PKTTYAGENT: [&str; 3] = ["/usr/bin/pkttyagent", "/bin/pkttyagent", "/run/current-system/sw/bin/pkttyagent"];

const BLKGETSIZE: libc::Ioctl = libc::BLKSSZGET - 104 + 96;
const BLKFLSBUF: libc::Ioctl = libc::BLKSSZGET - 104 + 97;

const VIRTUAL_FS: [&str; 24] = [
    "tmpfs", "ramfs", "rootfs", "devtmpfs", "proc", "sysfs", "cgroup", "cgroup2", "devpts", "mqueue", "securityfs",
    "debugfs", "tracefs", "pstore", "bpf", "configfs", "fusectl", "hugetlbfs", "efivarfs", "binfmt_misc", "nsfs",
    "rpc_pipefs", "selinuxfs", "autofs",
];
const VIRTUAL_FUSE: [&str; 4] = ["fuse.lxcfs", "fuse.portal", "fuse.gvfsd-fuse", "fuse.xdg-document-portal"];
const NETWORK_FS: [&str; 16] = [
    "nfs", "nfs4", "cifs", "smb3", "smbfs", "ceph", "9p", "virtiofs", "afs", "glusterfs", "lustre", "fuse.sshfs",
    "fuse.glusterfs", "fuse.s3fs", "fuse.rclone", "davfs",
];
const EXCLUDED: [(&str, &str); 17] = [
    ("zram", "a compressed RAM device"),
    ("ram", "a RAM block device"),
    ("nbd", "a network block device"),
    ("dm-", "a device-mapper device (LVM, encryption or multipath)"),
    ("md", "a software RAID device"),
    ("sr", "an optical drive"),
    ("fd", "a floppy drive"),
    ("zd", "a ZFS volume"),
    ("rbd", "a Ceph block device"),
    ("drbd", "a replicated block device"),
    ("bcache", "a bcache device"),
    ("nullb", "a null block device"),
    ("pmem", "persistent memory"),
    ("ublkb", "a userspace block device"),
    ("mtdblock", "raw flash memory"),
    ("ubiblock", "raw flash memory"),
    ("vd", "a virtual machine disk"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SysEntry {
    pub dev: Option<String>,
    pub partition: bool,
    pub parent: Option<String>,
    pub removable: Option<String>,
    pub ro: Option<String>,
    pub size: Option<String>,
    pub logical_block_size: Option<String>,
    pub holders: Vec<String>,
    pub slaves: Vec<String>,
    pub device_path: Option<String>,
    pub backing_file: Option<String>,
    pub mmc_type: Option<String>,
    pub mmc_name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathStat {
    pub dev: (u32, u32),
    pub rdev: (u32, u32),
    pub ino: u64,
    pub uid: u32,
    pub kind: String,
    pub real: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathFact {
    Found(PathStat),
    Missing,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub label: String,
    pub path: String,
    pub may_be_missing: bool,
    pub may_be_fuse: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capture {
    pub lsblk: String,
    pub sys: BTreeMap<String, SysEntry>,
    pub mountinfo: String,
    pub swaps: String,
    pub paths: BTreeMap<String, PathFact>,
    pub anchors: Vec<Anchor>,
    pub uid: u32,
}

#[derive(Clone, Debug, Default)]
struct LsDev {
    kname: String,
    top: bool,
    maj_min: Option<(u32, u32)>,
    kind: Option<String>,
    size: Option<u64>,
    rm: Option<bool>,
    hotplug: Option<bool>,
    ro: Option<bool>,
    tran: Option<String>,
    vendor: Option<String>,
    model: Option<String>,
    serial: Option<String>,
    log_sec: Option<u64>,
    fstype: Option<String>,
    uuid: Option<String>,
    label: Option<String>,
}

#[derive(Clone, Debug)]
struct Mount {
    dev: (u32, u32),
    point: String,
    fstype: String,
    source: String,
    options: Vec<(String, String)>,
}

struct Swap {
    path: String,
    partition: bool,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub protected: BTreeMap<String, String>,
    pub mounted: BTreeMap<String, Vec<(String, String)>>,
    pub candidates: Vec<String>,
    ls: BTreeMap<String, LsDev>,
    sys: BTreeMap<String, SysEntry>,
    children: BTreeMap<String, Vec<String>>,
    paths: BTreeMap<String, PathFact>,
    uid: u32,
}

impl Snapshot {
    pub fn volumes(&self, disk: &str) -> Vec<String> {
        self.mounted.get(disk).map(|v| v.iter().map(|(_, p)| p.clone()).collect()).unwrap_or_default()
    }
}

fn opt_text(v: &Option<String>) -> Value {
    v.as_ref().map(|s| Value::String(s.clone())).unwrap_or(Value::Null)
}

fn get_text(o: &Map<String, Value>, k: &str) -> Option<String> {
    match o.get(k)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(if *b { "1".into() } else { "0".into() }),
        _ => None,
    }
}

fn get_list(o: &Map<String, Value>, k: &str) -> Vec<String> {
    o.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn lines_value(text: &str) -> Value {
    Value::Array(text.lines().map(|l| Value::String(l.to_string())).collect())
}

fn lines_text(v: Option<&Value>) -> Result<String, String> {
    match v {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(a)) => {
            let mut out = String::new();
            for l in a {
                out.push_str(l.as_str().ok_or("line is not text")?);
                out.push('\n');
            }
            Ok(out)
        }
        Some(_) => Err("unexpected value".into()),
    }
}

fn pair_text(p: (u32, u32)) -> String {
    format!("{}:{}", p.0, p.1)
}

impl Capture {
    pub fn to_json(&self) -> String {
        let lsblk = serde_json::from_str::<Value>(&self.lsblk).unwrap_or_else(|_| Value::String(self.lsblk.clone()));
        let mut sys = Map::new();
        for (k, e) in &self.sys {
            sys.insert(
                k.clone(),
                json!({
                    "dev": opt_text(&e.dev),
                    "partition": e.partition,
                    "parent": opt_text(&e.parent),
                    "removable": opt_text(&e.removable),
                    "ro": opt_text(&e.ro),
                    "size": opt_text(&e.size),
                    "logical_block_size": opt_text(&e.logical_block_size),
                    "holders": e.holders,
                    "slaves": e.slaves,
                    "device_path": opt_text(&e.device_path),
                    "backing_file": opt_text(&e.backing_file),
                    "mmc_type": opt_text(&e.mmc_type),
                    "mmc_name": opt_text(&e.mmc_name),
                }),
            );
        }
        let mut paths = Map::new();
        for (k, f) in &self.paths {
            let v = match f {
                PathFact::Found(s) => json!({
                    "dev": pair_text(s.dev),
                    "rdev": pair_text(s.rdev),
                    "ino": s.ino,
                    "uid": s.uid,
                    "kind": s.kind,
                    "real": opt_text(&s.real),
                }),
                PathFact::Missing => json!({ "missing": true }),
                PathFact::Failed(e) => json!({ "error": e }),
            };
            paths.insert(k.clone(), v);
        }
        let anchors: Vec<Value> = self
            .anchors
            .iter()
            .map(|a| {
                json!({ "label": a.label, "path": a.path, "may_be_missing": a.may_be_missing, "may_be_fuse": a.may_be_fuse })
            })
            .collect();
        let doc = json!({
            "lsblk": lsblk,
            "sys": sys,
            "mountinfo": lines_value(&self.mountinfo),
            "swaps": lines_value(&self.swaps),
            "paths": paths,
            "anchors": anchors,
            "uid": self.uid,
        });
        serde_json::to_string_pretty(&doc).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Result<Capture, String> {
        let doc: Value = serde_json::from_str(text).map_err(|e| format!("capture is not JSON: {e}"))?;
        let o = doc.as_object().ok_or("capture is not an object")?;
        let lsblk = match o.get("lsblk") {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => return Err("capture has no lsblk".into()),
        };
        let mut sys = BTreeMap::new();
        for (k, v) in o.get("sys").and_then(Value::as_object).ok_or("capture has no sys")? {
            let e = v.as_object().ok_or("sys entry is not an object")?;
            sys.insert(
                k.clone(),
                SysEntry {
                    dev: get_text(e, "dev"),
                    partition: e.get("partition").and_then(Value::as_bool).unwrap_or(false),
                    parent: get_text(e, "parent"),
                    removable: get_text(e, "removable"),
                    ro: get_text(e, "ro"),
                    size: get_text(e, "size"),
                    logical_block_size: get_text(e, "logical_block_size"),
                    holders: get_list(e, "holders"),
                    slaves: get_list(e, "slaves"),
                    device_path: get_text(e, "device_path"),
                    backing_file: get_text(e, "backing_file"),
                    mmc_type: get_text(e, "mmc_type"),
                    mmc_name: get_text(e, "mmc_name"),
                },
            );
        }
        let mut paths = BTreeMap::new();
        if let Some(p) = o.get("paths").and_then(Value::as_object) {
            for (k, v) in p {
                let e = v.as_object().ok_or("path fact is not an object")?;
                let fact = if e.get("missing").and_then(Value::as_bool) == Some(true) {
                    PathFact::Missing
                } else if let Some(err) = get_text(e, "error") {
                    PathFact::Failed(err)
                } else {
                    let pair = |key: &str| get_text(e, key).as_deref().and_then(parse_majmin).ok_or(format!("bad {key}"));
                    PathFact::Found(PathStat {
                        dev: pair("dev")?,
                        rdev: pair("rdev")?,
                        ino: e.get("ino").and_then(Value::as_u64).unwrap_or(0),
                        uid: e.get("uid").and_then(Value::as_u64).and_then(|u| u32::try_from(u).ok()).ok_or("bad uid")?,
                        kind: get_text(e, "kind").ok_or("no kind")?,
                        real: get_text(e, "real"),
                    })
                };
                paths.insert(k.clone(), fact);
            }
        }
        let mut anchors = Vec::new();
        for a in o.get("anchors").and_then(Value::as_array).cloned().unwrap_or_default() {
            let a = a.as_object().ok_or("anchor is not an object")?.clone();
            anchors.push(Anchor {
                label: get_text(&a, "label").ok_or("anchor without label")?,
                path: get_text(&a, "path").ok_or("anchor without path")?,
                may_be_missing: a.get("may_be_missing").and_then(Value::as_bool).unwrap_or(false),
                may_be_fuse: a.get("may_be_fuse").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        Ok(Capture {
            lsblk,
            sys,
            mountinfo: lines_text(o.get("mountinfo"))?,
            swaps: lines_text(o.get("swaps"))?,
            paths,
            anchors,
            uid: o.get("uid").and_then(Value::as_u64).and_then(|u| u32::try_from(u).ok()).ok_or("capture has no uid")?,
        })
    }
}

pub fn parse_majmin(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.trim().split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn unescape_octal(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = u32::from(b[i + 1] - b'0') * 64 + u32::from(b[i + 2] - b'0') * 8 + u32::from(b[i + 3] - b'0');
            if let Ok(byte) = u8::try_from(v) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_flag(o: &Map<String, Value>, k: &str) -> Option<bool> {
    match o.get(k)? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => match n.as_u64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
        Value::String(s) => text_flag(s),
        _ => None,
    }
}

fn text_flag(s: &str) -> Option<bool> {
    match s.trim() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn json_u64(o: &Map<String, Value>, k: &str) -> Option<u64> {
    match o.get(k)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn json_str(o: &Map<String, Value>, k: &str) -> Option<String> {
    match o.get(k)? {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        }
        _ => None,
    }
}

fn parse_lsblk(text: &str) -> Result<BTreeMap<String, LsDev>, String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("lsblk output is not JSON ({e})"))?;
    let top = doc.get("blockdevices").and_then(Value::as_array).ok_or("lsblk output has no blockdevices")?;
    let mut out = BTreeMap::new();
    fn walk(items: &[Value], top: bool, out: &mut BTreeMap<String, LsDev>) -> Result<(), String> {
        for item in items {
            let o = item.as_object().ok_or("lsblk entry is not an object")?;
            let kname = json_str(o, "kname").ok_or("lsblk entry without KNAME")?;
            let d = LsDev {
                kname: kname.clone(),
                top,
                maj_min: json_str(o, "maj:min").as_deref().and_then(parse_majmin),
                kind: json_str(o, "type"),
                size: json_u64(o, "size"),
                rm: json_flag(o, "rm"),
                hotplug: json_flag(o, "hotplug"),
                ro: json_flag(o, "ro"),
                tran: json_str(o, "tran"),
                vendor: json_str(o, "vendor"),
                model: json_str(o, "model"),
                serial: json_str(o, "serial"),
                log_sec: json_u64(o, "log-sec"),
                fstype: json_str(o, "fstype"),
                uuid: json_str(o, "uuid"),
                label: json_str(o, "label"),
            };
            match o.get("children") {
                None | Some(Value::Null) => {}
                Some(Value::Array(c)) => walk(c, false, out)?,
                Some(_) => return Err("lsblk children is not a list".into()),
            }
            match out.get_mut(&kname) {
                Some(prev) => prev.top |= top,
                None => {
                    out.insert(kname, d);
                }
            }
        }
        Ok(())
    }
    walk(top, true, &mut out)?;
    Ok(out)
}

fn split_options(raw: &str) -> Vec<(String, String)> {
    raw.split(',')
        .map(|o| match o.split_once('=') {
            Some((k, v)) => (k.to_string(), unescape_octal(v)),
            None => (o.to_string(), String::new()),
        })
        .collect()
}

fn parse_mountinfo(text: &str) -> Result<Vec<Mount>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let bad = || format!("line {} of the mount table is malformed", n + 1);
        let f: Vec<&str> = line.split(' ').collect();
        let sep = f.iter().skip(6).position(|x| *x == "-").map(|p| p + 6).ok_or_else(bad)?;
        if f.len() < sep + 3 || !f[4].starts_with('/') {
            return Err(bad());
        }
        let dev = parse_majmin(f[2]).ok_or_else(bad)?;
        out.push(Mount {
            dev,
            point: unescape_octal(f[4]),
            fstype: unescape_octal(f[sep + 1]),
            source: unescape_octal(f[sep + 2]),
            options: f.get(sep + 3).map(|o| split_options(o)).unwrap_or_default(),
        });
    }
    if out.is_empty() {
        return Err("the mount table is empty".into());
    }
    Ok(out)
}

fn parse_swaps(text: &str) -> Result<Vec<Swap>, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(header) = lines.next() else { return Ok(Vec::new()) };
    if !header.starts_with("Filename") {
        return Err("/proc/swaps has an unexpected format".into());
    }
    let mut out = Vec::new();
    for line in lines {
        let mut it = line.split_whitespace();
        let (Some(path), Some(kind)) = (it.next(), it.next()) else {
            return Err("/proc/swaps has a malformed line".into());
        };
        let partition = match kind {
            "partition" => true,
            "file" => false,
            other => return Err(format!("/proc/swaps lists an unknown swap type {other}")),
        };
        out.push(Swap { path: unescape_octal(path), partition });
    }
    Ok(out)
}

fn split_lowerdir(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ':' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn overlay_dirs(options: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in options {
        match k.as_str() {
            "lowerdir" => out.extend(split_lowerdir(v)),
            "lowerdir+" | "datadir+" | "upperdir" | "workdir" => out.push(v.clone()),
            _ => {}
        }
    }
    out
}

fn under(path: &str, point: &str) -> bool {
    point == "/" || path == point || path.strip_prefix(point).is_some_and(|rest| rest.starts_with('/'))
}

fn mount_of_stat<'a>(mounts: &'a [Mount], path: &str, st: &PathStat) -> Option<&'a Mount> {
    if let Some(m) = mounts.iter().rev().find(|m| m.dev == st.dev) {
        return Some(m);
    }
    let real = st.real.as_deref().unwrap_or(path);
    mounts
        .iter()
        .filter(|m| under(real, &m.point))
        .max_by_key(|m| m.point.len())
        .filter(|m| matches!(m.fstype.as_str(), "btrfs" | "bcachefs"))
}

pub fn is_system_mount(point: &str) -> bool {
    const EXACT: [&str; 17] = [
        "/", "/boot", "/efi", "/usr", "/var", "/home", "/opt", "/srv", "/root", "/etc", "/nix", "/gnu", "/sysroot",
        "/cdrom", "/rofs", "/lib/live/mount/medium", "/run/initramfs/live",
    ];
    const PREFIX: [&str; 10] =
        ["/boot/", "/efi/", "/usr/", "/var/", "/nix/", "/gnu/", "/sysroot/", "/run/live/", "/run/initramfs/", "/run/archiso/"];
    EXACT.contains(&point) || PREFIX.iter().any(|p| point.starts_with(p))
}

enum Unresolved {
    Missing(String),
    Fuse(String),
    Other(String),
}

impl Unresolved {
    fn text(&self) -> &str {
        match self {
            Unresolved::Missing(s) | Unresolved::Fuse(s) | Unresolved::Other(s) => s,
        }
    }
}

struct World<'a> {
    cap: &'a Capture,
    ls: BTreeMap<String, LsDev>,
    mounts: Vec<Mount>,
    by_dev: BTreeMap<(u32, u32), String>,
    children: BTreeMap<String, Vec<String>>,
}

impl World<'_> {
    fn whole_of(&self, k: &str) -> String {
        match self.cap.sys.get(k) {
            Some(e) if e.partition => e.parent.clone().unwrap_or_else(|| k.to_string()),
            _ => k.to_string(),
        }
    }

    fn stat(&self, path: &str) -> Result<&PathStat, Unresolved> {
        match self.cap.paths.get(path) {
            Some(PathFact::Found(s)) => Ok(s),
            Some(PathFact::Missing) => Err(Unresolved::Missing(format!("{path} does not exist"))),
            Some(PathFact::Failed(e)) => Err(Unresolved::Other(format!("cannot inspect {path} ({e})"))),
            None => Err(Unresolved::Other(format!("no facts were collected about {path}"))),
        }
    }

    fn device_of_node(&self, path: &str) -> Result<String, Unresolved> {
        let st = self.stat(path).map_err(|u| Unresolved::Other(u.text().to_string()))?;
        if st.kind != "block" {
            return Err(Unresolved::Other(format!("{path} is not a block device")));
        }
        self.by_dev
            .get(&st.rdev)
            .cloned()
            .ok_or_else(|| Unresolved::Other(format!("{path} is not in /sys/class/block")))
    }

    fn devices_of_path(&self, path: &str, depth: usize) -> Result<Vec<String>, Unresolved> {
        let st = self.stat(path)?;
        let m = mount_of_stat(&self.mounts, path, st)
            .ok_or_else(|| Unresolved::Other(format!("{path} is not on any mounted file system")))?;
        self.devices_of_mount(m, depth)
    }

    fn devices_of_mount(&self, m: &Mount, depth: usize) -> Result<Vec<String>, Unresolved> {
        if depth > 8 {
            return Err(Unresolved::Other("the storage stack is nested too deeply".into()));
        }
        if m.dev.0 != 0 {
            return self.by_dev.get(&m.dev).map(|k| vec![k.clone()]).ok_or_else(|| {
                Unresolved::Other(format!("the device {} that holds {} is not in /sys/class/block", pair_text(m.dev), m.point))
            });
        }
        let fs = m.fstype.as_str();
        if VIRTUAL_FS.contains(&fs) || VIRTUAL_FUSE.contains(&fs) || NETWORK_FS.contains(&fs) {
            return Ok(Vec::new());
        }
        if fs == "overlay" {
            let dirs = overlay_dirs(&m.options);
            if dirs.is_empty() {
                return Err(Unresolved::Other(format!("the overlay on {} does not name its layers", m.point)));
            }
            let mut out = Vec::new();
            for d in dirs {
                let devs = self.devices_of_path(&d, depth + 1).map_err(|u| match u {
                    Unresolved::Missing(_) => Unresolved::Other(format!("its overlay layer {d} is not visible here")),
                    u => Unresolved::Other(format!("its overlay layer {d} cannot be traced ({})", u.text())),
                })?;
                out.extend(devs);
            }
            return Ok(out);
        }
        if fs == "zfs" {
            let pool = m.source.split('/').next().unwrap_or("");
            let members: Vec<String> = self
                .ls
                .values()
                .filter(|d| d.fstype.as_deref() == Some("zfs_member") && d.label.as_deref() == Some(pool))
                .map(|d| d.kname.clone())
                .collect();
            if pool.is_empty() || members.is_empty() {
                return Err(Unresolved::Other(format!("cannot find the disks of the ZFS pool behind {}", m.point)));
            }
            return Ok(members);
        }
        if fs == "fuse" || fs.starts_with("fuse.") || fs == "fuseblk" {
            return Err(Unresolved::Fuse(format!("{} is a FUSE file system ({fs})", m.point)));
        }
        if m.source.starts_with("/dev/") {
            let mut out = Vec::new();
            for src in m.source.split(':') {
                out.push(self.device_of_node(src)?);
            }
            if fs == "btrfs" {
                let uuids: BTreeSet<String> = out.iter().filter_map(|k| self.ls.get(k)?.uuid.clone()).collect();
                for d in self.ls.values() {
                    if d.fstype.as_deref() == Some("btrfs") && d.uuid.as_ref().is_some_and(|u| uuids.contains(u)) {
                        out.push(d.kname.clone());
                    }
                }
            }
            return Ok(out);
        }
        Err(Unresolved::Other(format!("cannot tell which disk holds {} ({fs} from {})", m.point, m.source)))
    }

    fn protect(&self, start: Vec<String>, why: &str, out: &mut BTreeMap<String, String>, depth: usize) -> Result<(), String> {
        let mut queue: Vec<(String, bool)> = start.into_iter().map(|k| (k, false)).collect();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some((k, via_stack)) = queue.pop() {
            if !seen.insert(k.clone()) {
                continue;
            }
            let e = self.cap.sys.get(&k).ok_or_else(|| format!("{k} is not in /sys/class/block"))?;
            if e.partition {
                let p = e.parent.clone().ok_or_else(|| format!("partition {k} has no parent disk"))?;
                queue.push((p, via_stack));
            } else {
                let text = if via_stack {
                    format!("{why}, through a shared LVM, RAID or encryption stack")
                } else {
                    why.to_string()
                };
                out.entry(k.clone()).or_insert(text);
                for c in self.children.get(&k).into_iter().flatten() {
                    queue.push((c.clone(), via_stack));
                }
            }
            for s in &e.slaves {
                queue.push((s.clone(), via_stack));
            }
            for h in &e.holders {
                queue.push((h.clone(), true));
            }
            if let Some(b) = &e.backing_file {
                if depth > 8 {
                    return Err("loop devices are nested too deeply".into());
                }
                let devs = self.devices_of_path(b, depth + 1).map_err(|u| {
                    format!("cannot tell which disk holds {b}, the file behind {k} ({})", u.text())
                })?;
                for d in devs {
                    queue.push((d, via_stack));
                }
            }
        }
        Ok(())
    }
}

fn valid_kernel_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.as_bytes()[0].is_ascii_lowercase()
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn build_snapshot(cap: &Capture) -> Result<Snapshot, String> {
    let ls = parse_lsblk(&cap.lsblk)?;
    let mounts = parse_mountinfo(&cap.mountinfo)?;
    let swaps = parse_swaps(&cap.swaps)?;
    let mut by_dev: BTreeMap<(u32, u32), String> = BTreeMap::new();
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, e) in &cap.sys {
        let dev = e.dev.as_deref().and_then(parse_majmin).ok_or_else(|| format!("/sys/class/block/{k}/dev is unreadable"))?;
        if by_dev.insert(dev, k.clone()).is_some() {
            return Err(format!("two block devices share the number {}", pair_text(dev)));
        }
        if e.partition {
            let p = e.parent.as_ref().filter(|p| cap.sys.contains_key(*p)).ok_or_else(|| format!("partition {k} has no known parent"))?;
            children.entry(p.clone()).or_default().push(k.clone());
        }
    }
    let w = World { cap, ls, mounts, by_dev, children };
    let mut protected: BTreeMap<String, String> = BTreeMap::new();
    for a in &cap.anchors {
        match w.devices_of_path(&a.path, 0) {
            Ok(devs) => w.protect(devs, &format!("it holds {}", a.label), &mut protected, 0)?,
            Err(Unresolved::Missing(_)) if a.may_be_missing => {}
            Err(Unresolved::Fuse(_)) if a.may_be_fuse => {}
            Err(u) => return Err(format!("cannot tell which disk holds {}: {}", a.label, u.text())),
        }
    }
    for m in &w.mounts {
        if is_system_mount(&m.point) {
            let devs = w
                .devices_of_mount(m, 0)
                .map_err(|u| format!("cannot tell which disk holds the system mount {}: {}", m.point, u.text()))?;
            w.protect(devs, &format!("it holds the system mount {}", m.point), &mut protected, 0)?;
        }
    }
    for s in &swaps {
        let devs = if s.partition { w.device_of_node(&s.path).map(|d| vec![d]) } else { w.devices_of_path(&s.path, 0) };
        let devs = devs.map_err(|u| format!("cannot tell which disk holds the swap space {}: {}", s.path, u.text()))?;
        w.protect(devs, &format!("it holds swap space ({})", s.path), &mut protected, 0)?;
    }
    let mut mounted: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for m in &w.mounts {
        let devs: Vec<String> = if m.dev.0 != 0 {
            w.by_dev.get(&m.dev).cloned().into_iter().collect()
        } else if m.source.starts_with("/dev/") {
            m.source.split(':').filter_map(|s| w.device_of_node(s).ok()).collect()
        } else {
            Vec::new()
        };
        for d in devs {
            let list = mounted.entry(w.whole_of(&d)).or_default();
            if !list.iter().any(|(_, p)| p == &m.point) {
                list.push((d, m.point.clone()));
            }
        }
    }
    let candidates: Vec<String> = w
        .ls
        .values()
        .filter(|d| d.top && matches!(d.kind.as_deref(), Some("disk") | Some("loop")))
        .map(|d| d.kname.clone())
        .collect();
    let World { ls, children, .. } = w;
    Ok(Snapshot { protected, mounted, candidates, ls, sys: cap.sys.clone(), children, paths: cap.paths.clone(), uid: cap.uid })
}

pub fn parse_name(input: &str) -> Result<String, String> {
    let s = input.trim();
    let name = s.strip_prefix("/dev/").unwrap_or(s);
    if !valid_kernel_name(name) {
        return Err(format!("\"{input}\" is not a device name like sdb or /dev/sdb"));
    }
    Ok(name.to_string())
}

fn is_loop_name(name: &str) -> bool {
    name.strip_prefix("loop").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn excluded_class(name: &str) -> Option<&'static str> {
    if let Some(rest) = name.strip_prefix("mmcblk")
        && (rest.contains("boot") || rest.contains("rpmb"))
    {
        return Some("an eMMC boot or RPMB area");
    }
    for (prefix, what) in EXCLUDED {
        if let Some(rest) = name.strip_prefix(prefix) {
            let next_is_digit = rest.bytes().next().is_some_and(|b| b.is_ascii_digit());
            let letter_name = prefix == "vd" && rest.bytes().next().is_some_and(|b| b.is_ascii_lowercase());
            if next_is_digit || letter_name {
                return Some(what);
            }
        }
    }
    None
}

fn component_is(path: &str, prefix: &str) -> bool {
    path.split('/').any(|c| c.strip_prefix(prefix).is_some_and(|r| r.bytes().next().is_some_and(|b| b.is_ascii_digit())))
}

fn transport_of(path: Option<&str>) -> &'static str {
    let Some(p) = path else { return "unknown" };
    if p.contains("/devices/virtual/") {
        "virtual"
    } else if component_is(p, "usb") {
        "usb"
    } else if p.split('/').any(|c| c == "mmc_host") {
        "mmc"
    } else if p.split('/').any(|c| c == "nvme") {
        "nvme"
    } else if p.contains("/virtio") {
        "virtio"
    } else if component_is(p, "ata") {
        "ata"
    } else {
        "other"
    }
}

fn display_name(ls: &LsDev, sys: &SysEntry) -> String {
    let parts: Vec<String> = [&ls.vendor, &ls.model]
        .iter()
        .filter_map(|v| v.as_deref())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect();
    if !parts.is_empty() {
        return parts.join(" ");
    }
    match sys.mmc_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => format!("SD card {n}"),
        None => "Unnamed drive".into(),
    }
}

pub fn evaluate(requested: &str, snap: &Snapshot, policy: Policy) -> Verdict {
    let name = match parse_name(requested) {
        Ok(n) => n,
        Err(reason) => return Verdict::refused(requested, reason),
    };
    let node = format!("/dev/{name}");
    let Some(sys) = snap.sys.get(&name) else {
        return Verdict::refused(&node, "the kernel does not know this device");
    };
    if sys.partition {
        let parent = sys.parent.clone().unwrap_or_default();
        return Verdict::refused(&node, format!("it is a partition; choose the whole disk /dev/{parent}"));
    }
    let Some(ls) = snap.ls.get(&name) else {
        return Verdict::refused(&node, "lsblk does not list this device");
    };
    let mut reasons: Vec<String> = Vec::new();
    if let Some(why) = snap.protected.get(&name) {
        reasons.push(why.clone());
    }
    let is_loop = is_loop_name(&name);
    match (is_loop, ls.kind.as_deref(), excluded_class(&name)) {
        (true, Some("loop"), _) => {}
        (true, _, _) => reasons.push("lsblk does not report it as a loop device".into()),
        (false, _, Some(what)) => reasons.push(format!("it is {what}")),
        (false, Some("disk"), None) => {}
        (false, other, None) => reasons.push(format!("it is not a whole disk (type {})", other.unwrap_or("unknown"))),
    }
    let dev = sys.dev.as_deref().and_then(parse_majmin);
    if dev.is_none() || dev != ls.maj_min {
        reasons.push("lsblk and /sys disagree about its device number".into());
    }
    let sys_size = sys.size.as_deref().and_then(|s| s.trim().parse::<u64>().ok()).and_then(|n| n.checked_mul(512));
    let size = match (sys_size, ls.size) {
        (Some(a), Some(b)) if a == b => a,
        (Some(_), Some(_)) => {
            reasons.push("lsblk and /sys disagree about its size".into());
            0
        }
        _ => {
            reasons.push("its size is unknown".into());
            0
        }
    };
    if size == 0 && sys_size == ls.size && sys_size.is_some() {
        reasons.push("it has no media (size is zero)".into());
    }
    let sys_lbs = sys.logical_block_size.as_deref().and_then(|s| s.trim().parse::<u64>().ok());
    let block_size = match (sys_lbs, ls.log_sec) {
        (Some(a), Some(b)) if a == b => a,
        (Some(_), Some(_)) => {
            reasons.push("lsblk and /sys disagree about its block size".into());
            0
        }
        _ => {
            reasons.push("its block size is unknown".into());
            0
        }
    };
    if block_size != 0 && !matches!(block_size, 512 | 1024 | 2048 | 4096) {
        reasons.push("its block size is unusual".into());
    }
    if block_size != 0 && size % block_size != 0 {
        reasons.push("its size is not a whole number of blocks".into());
    }
    match (sys.ro.as_deref().and_then(text_flag), ls.ro) {
        (Some(false), Some(false)) => {}
        (Some(true), _) | (_, Some(true)) => {
            reasons.push("the drive is read-only (check the lock switch on SD cards)".into())
        }
        _ => reasons.push("the kernel does not say whether it is writable".into()),
    }
    let rm = match (sys.removable.as_deref().and_then(text_flag), ls.rm) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(_), Some(_)) => {
            reasons.push("lsblk and /sys disagree about whether it is removable".into());
            None
        }
        _ => {
            reasons.push("the kernel does not say whether it is removable".into());
            None
        }
    };
    let mut busy: Vec<String> = sys.holders.clone();
    for part in snap.children.get(&name).into_iter().flatten() {
        if let Some(p) = snap.sys.get(part) {
            busy.extend(p.holders.iter().cloned());
        }
    }
    if !busy.is_empty() {
        reasons.push(format!(
            "it is in use by {} (device-mapper, LVM, RAID or encryption); close that first",
            busy.join(", ")
        ));
    }
    let volumes = snap.volumes(&name);
    let transport = transport_of(sys.device_path.as_deref());
    let mut media_extra = String::new();
    let (kind, bus) = if is_loop {
        if !policy.allow_ram_disks {
            reasons.push("it is a test disk; loop devices are only allowed in debug mode".into());
        }
        match sys.backing_file.as_deref() {
            None => reasons.push("it has no backing file".into()),
            Some(b) if b.ends_with("(deleted)") => reasons.push("its backing file was deleted".into()),
            Some(b) if !b.starts_with('/') => reasons.push("its backing file path is not absolute".into()),
            Some(b) => {
                media_extra = b.to_string();
                match snap.paths.get(b) {
                    Some(PathFact::Found(st)) if st.kind != "file" => {
                        reasons.push("its backing file is not a regular file".into())
                    }
                    Some(PathFact::Found(st)) if st.uid != snap.uid => {
                        reasons.push(format!("its backing file belongs to user {}, not to you", st.uid))
                    }
                    Some(PathFact::Found(_)) => {}
                    _ => reasons.push("its backing file cannot be inspected".into()),
                }
            }
        }
        if !volumes.is_empty() {
            reasons.push("it has mounted file systems; set up test loop devices without mounting them".into());
        }
        (DriveKind::DiskImage, "Loop device".to_string())
    } else {
        let usb = transport == "usb";
        if usb != (ls.tran.as_deref() == Some("usb")) {
            reasons.push("lsblk and /sys disagree about how it is connected".into());
        }
        if transport == "virtual" {
            reasons.push("it is a virtual device".into());
        }
        let sd = transport == "mmc" && sys.mmc_type.as_deref() == Some("SD");
        if transport == "mmc" {
            match sys.mmc_type.as_deref() {
                Some("SD") => {}
                Some("MMC") => reasons.push("it is built-in eMMC storage, not an SD card".into()),
                _ => reasons.push("the kernel does not say whether this MMC device is an SD card".into()),
            }
        }
        if !(rm == Some(true) || ls.hotplug == Some(true) || usb || sd) {
            reasons.push("it is not a removable, USB or SD card drive (internal disks are never used)".into());
        }
        let kind = if rm == Some(true) || sd { DriveKind::Removable } else { DriveKind::External };
        let bus = if usb {
            "USB".to_string()
        } else if sd {
            "SD card".to_string()
        } else {
            ls.tran.as_deref().map(str::to_uppercase).unwrap_or_else(|| "Hot-plug".into())
        };
        (kind, bus)
    };

    if !reasons.is_empty() {
        return Verdict::Refused(Refusal { device: node, reasons });
    }
    let name_text = if is_loop {
        let base = media_extra.rsplit('/').next().unwrap_or(&media_extra).to_string();
        format!("Disk image {base}")
    } else {
        display_name(ls, sys)
    };
    let media = [ls.vendor.as_deref(), ls.model.as_deref(), ls.serial.as_deref(), sys.mmc_name.as_deref(), Some(media_extra.as_str())]
        .iter()
        .map(|v| v.unwrap_or(""))
        .collect::<Vec<_>>()
        .join("|");
    let fingerprint = Fingerprint {
        size,
        block_size,
        media_name: Some(media),
        bus: Some(transport.to_string()),
        tree_path: sys.device_path.clone(),
        registry_name: sys.dev.clone(),
        kind,
    };
    Verdict::Allowed(Drive {
        id: name,
        raw_node: node.clone(),
        node,
        name: name_text,
        bus,
        size,
        block_size,
        kind,
        large: size > LARGE_DRIVE_BYTES,
        volumes,
        fingerprint,
    })
}

pub fn list_from(snap: &Snapshot, policy: Policy) -> Vec<Drive> {
    let mut drives: Vec<Drive> = snap
        .candidates
        .iter()
        .filter(|k| !snap.protected.contains_key(*k))
        .filter(|k| policy.allow_ram_disks || !is_loop_name(k))
        .filter_map(|k| match evaluate(k, snap, policy) {
            Verdict::Allowed(d) => Some(d),
            Verdict::Refused(_) => None,
        })
        .collect();
    drives.sort_by(|a, b| (a.kind.is_test_disk(), &a.id).cmp(&(b.kind.is_test_disk(), &b.id)));
    drives
}

fn find_tool(candidates: &[&'static str]) -> Option<&'static str> {
    candidates.iter().copied().find(|p| Path::new(p).is_file())
}

fn run_tool(program: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    let read_all = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = read_all(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = read_all(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => return Err(format!("{program} failed: {e}")),
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} did not finish within {} s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if !status.success() {
        let msg = String::from_utf8_lossy(&stderr).trim().to_string();
        let name = program.rsplit('/').next().unwrap_or(program);
        return Err(if msg.is_empty() { format!("{name} failed ({status})") } else { format!("{name}: {msg}") });
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

fn read_attr(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name)).ok().map(|s| s.trim_end_matches('\n').to_string())
}

fn list_dir(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

fn sys_entries() -> Result<BTreeMap<String, SysEntry>, String> {
    let root = Path::new("/sys/class/block");
    let rd = std::fs::read_dir(root).map_err(|e| format!("cannot read /sys/class/block ({e})"))?;
    let mut out = BTreeMap::new();
    for ent in rd {
        let ent = ent.map_err(|e| format!("cannot read /sys/class/block ({e})"))?;
        let name = ent.file_name().to_string_lossy().into_owned();
        let dir = root.join(&name);
        let real = std::fs::canonicalize(&dir).ok();
        let partition = dir.join("partition").exists();
        let parent = if partition {
            real.as_deref().and_then(Path::parent).and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned())
        } else {
            None
        };
        let mmc = name.starts_with("mmcblk") && !partition;
        out.insert(
            name,
            SysEntry {
                dev: read_attr(&dir, "dev"),
                partition,
                parent,
                removable: read_attr(&dir, "removable"),
                ro: read_attr(&dir, "ro"),
                size: read_attr(&dir, "size"),
                logical_block_size: if partition { None } else { read_attr(&dir, "queue/logical_block_size") },
                holders: list_dir(&dir.join("holders")),
                slaves: list_dir(&dir.join("slaves")),
                device_path: real.map(|p| p.to_string_lossy().into_owned()),
                backing_file: read_attr(&dir, "loop/backing_file"),
                mmc_type: if mmc { read_attr(&dir, "device/type") } else { None },
                mmc_name: if mmc { read_attr(&dir, "device/name") } else { None },
            },
        );
    }
    Ok(out)
}

fn split_dev(d: libc::dev_t) -> (u32, u32) {
    (libc::major(d), libc::minor(d))
}

fn path_fact(path: &str) -> PathFact {
    match std::fs::metadata(path) {
        Ok(m) => {
            let ft = m.file_type();
            let kind = if ft.is_file() {
                "file"
            } else if ft.is_dir() {
                "dir"
            } else if ft.is_block_device() {
                "block"
            } else if ft.is_char_device() {
                "char"
            } else {
                "other"
            };
            PathFact::Found(PathStat {
                dev: split_dev(m.dev()),
                rdev: split_dev(m.rdev()),
                ino: m.ino(),
                uid: m.uid(),
                kind: kind.into(),
                real: std::fs::canonicalize(path).ok().map(|p| p.to_string_lossy().into_owned()),
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => PathFact::Missing,
        Err(e) => PathFact::Failed(e.to_string()),
    }
}

fn home_of(uid: libc::uid_t) -> Option<String> {
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) };
    if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    let dir = unsafe { CStr::from_ptr(pwd.pw_dir) };
    Some(dir.to_string_lossy().into_owned()).filter(|d| d.starts_with('/'))
}

fn invoking_uid() -> Option<libc::uid_t> {
    ["SUDO_UID", "PKEXEC_UID"].iter().find_map(|v| std::env::var(v).ok()?.trim().parse::<libc::uid_t>().ok())
}

fn test_owner() -> u32 {
    let uid = unsafe { libc::getuid() };
    if uid == 0
        && let Some(u) = invoking_uid()
    {
        return u;
    }
    uid
}

fn live_anchors() -> Vec<Anchor> {
    let anchor = |label: &str, path: &str, may_be_missing: bool| Anchor {
        label: label.into(),
        path: path.into(),
        may_be_missing,
        may_be_fuse: false,
    };
    let mut out = vec![anchor("the running system (/)", "/", false)];
    for p in ["/boot", "/boot/efi", "/efi", "/usr", "/var", "/home"] {
        out.push(anchor(&format!("the system folder {p}"), p, true));
    }
    let mut homes: Vec<String> = Vec::new();
    homes.extend(home_of(unsafe { libc::getuid() }));
    homes.extend(std::env::var("HOME").ok().filter(|h| h.starts_with('/')));
    homes.extend(invoking_uid().and_then(home_of));
    homes.dedup();
    for h in homes {
        if !out.iter().any(|a| a.path == h) {
            out.push(anchor("your home folder", &h, true));
        }
    }
    let appimage = std::env::var("APPIMAGE").ok().filter(|p| p.starts_with('/'));
    out.push(Anchor {
        label: "this program".into(),
        path: "/proc/self/exe".into(),
        may_be_missing: false,
        may_be_fuse: appimage.is_some(),
    });
    if let Some(p) = appimage {
        out.push(anchor("this program (AppImage)", &p, false));
    }
    out
}

pub fn capture_live() -> Result<Capture, String> {
    let lsblk_path = find_tool(&LSBLK).ok_or("lsblk (util-linux) is not installed")?;
    let (lsblk, sys) = std::thread::scope(|s| {
        let a = s.spawn(|| run_tool(lsblk_path, &["-J", "-b", "-o", LSBLK_COLUMNS], Duration::from_secs(15)));
        let b = sys_entries();
        (a.join().unwrap_or_else(|_| Err("lsblk reader crashed".into())), b)
    });
    let lsblk = lsblk?;
    let sys = sys?;
    let mountinfo =
        std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| format!("cannot read the mount table ({e})"))?;
    let swaps = match std::fs::read_to_string("/proc/swaps") {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read /proc/swaps ({e})")),
    };
    let anchors = live_anchors();
    let mut wanted: BTreeSet<String> = anchors.iter().map(|a| a.path.clone()).collect();
    if let Ok(list) = parse_swaps(&swaps) {
        wanted.extend(list.into_iter().map(|s| s.path));
    }
    if let Ok(mounts) = parse_mountinfo(&mountinfo) {
        for m in &mounts {
            if m.source.starts_with("/dev/") {
                wanted.extend(m.source.split(':').map(str::to_string));
            }
            if m.fstype == "overlay" {
                wanted.extend(overlay_dirs(&m.options));
            }
        }
    }
    for e in sys.values() {
        if let Some(b) = e.backing_file.as_ref().filter(|b| b.starts_with('/')) {
            wanted.insert(b.clone());
        }
    }
    let paths: BTreeMap<String, PathFact> = wanted.into_iter().map(|p| {
        let f = path_fact(&p);
        (p, f)
    }).collect();
    Ok(Capture { lsblk, sys, mountinfo, swaps, paths, anchors, uid: test_owner() })
}

fn block_nodes() -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    if let Ok(dir) = std::fs::read_dir("/sys/class/block") {
        for e in dir.flatten() {
            let ino = std::fs::metadata(e.path()).map(|m| m.ino()).unwrap_or(0);
            out.insert(e.file_name().to_string_lossy().into_owned(), ino);
        }
    }
    out
}

fn snapshot() -> Result<Snapshot, String> {
    for attempt in 0..4u64 {
        if attempt > 0 {
            settle();
            std::thread::sleep(Duration::from_millis(200 * attempt));
        }
        let before = block_nodes();
        let result = capture_live().and_then(|c| build_snapshot(&c));
        if block_nodes() == before {
            return result;
        }
    }
    Err("the block devices kept changing while they were read; try again in a moment".into())
}

pub(crate) fn check(device: &str, policy: Policy) -> Verdict {
    if let Err(reason) = parse_name(device) {
        return Verdict::refused(device, reason);
    }
    match snapshot() {
        Ok(snap) => evaluate(device, &snap, policy),
        Err(e) => Verdict::refused(device, format!("cannot determine which disks hold the system ({e})")),
    }
}

pub(crate) fn list(policy: Policy) -> Result<Vec<Drive>, Error> {
    let snap = snapshot().map_err(|e| Error::System(format!("Cannot list drives: {e}")))?;
    Ok(list_from(&snap, policy))
}

pub(crate) fn mount_of(path: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let mounts = parse_mountinfo(&text).ok()?;
    let p = path.to_str()?;
    let PathFact::Found(st) = path_fact(p) else { return None };
    mount_of_stat(&mounts, p, &st).map(|m| (m.source.clone(), m.point.clone()))
}

pub(crate) fn device_of_mount_source(from: &str) -> Option<String> {
    from.strip_prefix("/dev/").map(str::to_string)
}

fn settle() {
    if let Some(u) = find_tool(&UDEVADM) {
        let _ = run_tool(u, &["settle", "--timeout=5"], Duration::from_secs(8));
    }
}

fn mounted_parts(drive: &Drive) -> Result<Vec<(String, String)>, Error> {
    let snap = snapshot().map_err(|e| Error::System(format!("Cannot read the mount table: {e}")))?;
    let mut list = snap.mounted.get(&drive.id).cloned().unwrap_or_default();
    list.sort_by_key(|(_, p)| std::cmp::Reverse(p.matches('/').count()));
    Ok(list)
}

pub(crate) fn unmount_disk(drive: &Drive) -> Result<(), Error> {
    let parts = mounted_parts(drive)?;
    if parts.is_empty() {
        return Ok(());
    }
    let root = unsafe { libc::geteuid() } == 0;
    let mut failures: Vec<String> = Vec::new();
    for (part, point) in &parts {
        let udisks = if root { None } else { find_tool(&UDISKSCTL) };
        let result = match (udisks, find_tool(&UMOUNT)) {
            (Some(u), _) => run_tool(u, &["unmount", "-b", &format!("/dev/{part}")], Duration::from_secs(300)),
            (None, Some(um)) => run_tool(um, &["--", point], Duration::from_secs(300)),
            (None, None) => Err("umount is not installed".into()),
        };
        if let Err(e) = result {
            failures.push(format!("{point} ({e})"));
        }
    }
    let left = mounted_parts(drive)?;
    if !left.is_empty() {
        let names: Vec<String> = left.iter().map(|(_, p)| p.clone()).collect();
        let detail = if failures.is_empty() { String::new() } else { format!(": {}", failures.join("; ")) };
        return Err(Error::System(format!(
            "Could not unmount {} on {}{detail}. Close any app using the drive and try again. Nothing was written.",
            names.join(", "),
            drive.name
        )));
    }
    Ok(())
}

pub(crate) fn eject_disk(drive: &Drive) -> Result<(), Error> {
    settle();
    unmount_disk(drive)?;
    if drive.fingerprint.bus.as_deref() == Some("mmc") {
        return Ok(());
    }
    let mut errors: Vec<String> = Vec::new();
    if let Some(u) = find_tool(&UDISKSCTL) {
        match run_tool(u, &["power-off", "-b", &drive.node], Duration::from_secs(60)) {
            Ok(_) => return Ok(()),
            Err(e) => errors.push(e),
        }
    }
    if let Some(e) = find_tool(&EJECT) {
        match run_tool(e, &[&drive.node], Duration::from_secs(60)) {
            Ok(_) => return Ok(()),
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        errors.push("neither udisksctl nor eject is installed".into());
    }
    Err(Error::System(errors.join("; ")))
}

fn open_error(path: &str, e: io::Error) -> Error {
    match e.raw_os_error() {
        Some(libc::EROFS) => Error::System(format!("{path} is read-only. Nothing was written.")),
        Some(libc::EACCES) | Some(libc::EPERM) => Error::Auth(format!(
            "Linux lets only root write to {path}. Run `sudo ingot flash ...`, or start the app with `sudo -E ingot-app`"
        )),
        Some(libc::EBUSY) => Error::System(format!(
            "{path} is in use: a partition is still mounted or another program holds the drive. Nothing was written."
        )),
        Some(libc::ENOENT) | Some(libc::ENXIO) | Some(libc::ENODEV) | Some(libc::ENOMEDIUM) => Error::DriveChanged,
        _ => Error::io(format!("Cannot open {path}"), e),
    }
}

struct TtyAgent(Child);

impl TtyAgent {
    fn start() -> Option<TtyAgent> {
        if !io::stdin().is_terminal() {
            return None;
        }
        let tool = find_tool(&PKTTYAGENT)?;
        let mut ends = [0 as libc::c_int; 2];
        if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return None;
        }
        let ready = unsafe { OwnedFd::from_raw_fd(ends[0]) };
        let notify = unsafe { OwnedFd::from_raw_fd(ends[1]) };
        let raw = notify.as_raw_fd();
        let mut cmd = Command::new(tool);
        cmd.arg("--process").arg(std::process::id().to_string()).arg("--fallback");
        cmd.arg("--notify-fd").arg(raw.to_string());
        unsafe {
            cmd.pre_exec(move || match libc::fcntl(raw, libc::F_SETFD, 0) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        let child = cmd.spawn().ok()?;
        drop(notify);
        let mut wait = libc::pollfd { fd: ready.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut wait, 1, 5000) };
        Some(TtyAgent(child))
    }
}

impl Drop for TtyAgent {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) };
        }
        let _ = self.0.wait();
    }
}

fn udisks_error(path: &str, error: CallError) -> Error {
    let without_udisks = || open_error(path, io::Error::from_raw_os_error(libc::EACCES));
    let (name, message) = match error {
        CallError::Unavailable => return without_udisks(),
        CallError::Broken(m) => return Error::Auth(format!("talking to udisks2 failed: {m}")),
        CallError::Remote { name, message } => (name, message),
    };
    match name.as_str() {
        "org.freedesktop.UDisks2.Error.NotAuthorizedDismissed" => Error::AuthCancelled,
        "org.freedesktop.UDisks2.Error.NotAuthorizedCanObtain" => Error::Auth(format!(
            "no password prompt is available in this session, so {path} cannot be opened. Run `sudo ingot flash ...`, or start the app with `sudo -E ./ingot-linux-x86_64.AppImage`"
        )),
        "org.freedesktop.UDisks2.Error.NotAuthorized" => {
            Error::Auth(format!(
                "the password was wrong, the password window was closed, or this account may not write to {path}. Nothing was written."
            ))
        }
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => without_udisks(),
        n if n.starts_with("org.freedesktop.DBus.Error.Spawn.") => without_udisks(),
        "org.freedesktop.DBus.Error.UnknownObject" | "org.freedesktop.DBus.Error.UnknownMethod" => Error::DriveChanged,
        _ if message.ends_with("Device or resource busy") => {
            open_error(path, io::Error::from_raw_os_error(libc::EBUSY))
        }
        _ => Error::Auth(format!("udisks2 could not open {path}: {message}")),
    }
}

fn udisks_open(drive: &Drive) -> Result<File, Error> {
    let path = drive.raw_node.as_str();
    let name = Path::new(path).file_name().and_then(|n| n.to_str()).ok_or(Error::DriveChanged)?;
    let object = dbus::block_object(name);
    let _agent = TtyAgent::start();
    let fd = match dbus::open_device(&object, libc::O_EXCL | libc::O_DIRECT) {
        Err(CallError::Remote { message, .. }) if message.ends_with("Invalid argument") => {
            dbus::open_device(&object, libc::O_EXCL)
        }
        other => other,
    };
    fd.map(File::from).map_err(|e| udisks_error(path, e))
}

fn direct_open(path: &str) -> io::Result<File> {
    let open = |flags| OpenOptions::new().read(true).write(true).custom_flags(flags).open(path);
    match open(libc::O_EXCL | libc::O_DIRECT) {
        Err(e) if e.raw_os_error() == Some(libc::EINVAL) => open(libc::O_EXCL),
        other => other,
    }
}

pub(crate) fn open_raw(drive: &Drive, auth: AuthMode, _prompt: &str) -> Result<File, Error> {
    let path = drive.raw_node.as_str();
    let root = unsafe { libc::geteuid() } == 0;
    let file = match direct_open(path) {
        Ok(f) => f,
        Err(e) if !root && auth != AuthMode::Never && e.kind() == io::ErrorKind::PermissionDenied => udisks_open(drive)?,
        Err(e) => return Err(open_error(path, e)),
    };
    check_opened(&file, drive)?;
    Ok(file)
}

fn check_opened(file: &File, drive: &Drive) -> Result<(), Error> {
    let meta = file.metadata().map_err(|e| Error::io("Cannot inspect the opened drive", e))?;
    if !meta.file_type().is_block_device() {
        return Err(Error::System("The opened drive is not a block device. Nothing was written.".into()));
    }
    let want = drive.fingerprint.registry_name.as_deref().and_then(parse_majmin).ok_or(Error::DriveChanged)?;
    if split_dev(meta.rdev()) != want {
        return Err(Error::DriveChanged);
    }
    let fd = file.as_raw_fd();
    let mut sector_size: libc::c_int = 0;
    let mut sectors: libc::c_ulong = 0;
    let r1 = unsafe { libc::ioctl(fd, libc::BLKSSZGET, &mut sector_size as *mut libc::c_int) };
    let r2 = unsafe { libc::ioctl(fd, BLKGETSIZE, &mut sectors as *mut libc::c_ulong) };
    if r1 != 0 || r2 != 0 {
        return Err(Error::System(format!(
            "Cannot read the drive geometry: {}. Nothing was written.",
            io::Error::last_os_error()
        )));
    }
    let bytes = (sectors as u64).checked_mul(512);
    if u64::try_from(sector_size).ok() != Some(drive.block_size) || bytes != Some(drive.size) {
        return Err(Error::DriveChanged);
    }
    Ok(())
}

pub(crate) fn sync_device(file: &File) -> Result<(), Error> {
    file.sync_all().map_err(|e| Error::io("Flushing the drive failed", e))?;
    let r = unsafe { libc::ioctl(file.as_raw_fd(), BLKFLSBUF, 0) };
    if r != 0 {
        let e = io::Error::last_os_error();
        let tolerated =
            matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM) | Some(libc::ENOTTY) | Some(libc::EINVAL));
        if !tolerated {
            return Err(Error::io("Flushing the drive's buffers failed", e));
        }
    }
    Ok(())
}

pub(crate) fn set_nocache(_file: &File) {}

pub(crate) fn is_test_disk(drive: &Drive) -> bool {
    drive.kind.is_test_disk()
}
