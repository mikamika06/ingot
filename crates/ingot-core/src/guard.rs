use std::collections::BTreeMap;
use std::fmt;

use plist::{Dictionary, Value};

use crate::error::Error;

pub const LARGE_DRIVE_BYTES: u64 = 140_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub allow_ram_disks: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Removable,
    External,
    RamDisk,
    DiskImage,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Removable => "Removable",
            DriveKind::External => "External",
            DriveKind::RamDisk => "RAM disk",
            DriveKind::DiskImage => "Disk image",
        }
    }

    pub fn is_test_disk(self) -> bool {
        matches!(self, DriveKind::RamDisk | DriveKind::DiskImage)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub(crate) size: u64,
    pub(crate) block_size: u64,
    pub(crate) media_name: Option<String>,
    pub(crate) bus: Option<String>,
    pub(crate) tree_path: Option<String>,
    pub(crate) registry_name: Option<String>,
    pub(crate) kind: DriveKind,
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub id: String,
    pub node: String,
    pub raw_node: String,
    pub name: String,
    pub bus: String,
    pub size: u64,
    pub block_size: u64,
    pub kind: DriveKind,
    pub large: bool,
    pub volumes: Vec<String>,
    pub(crate) fingerprint: Fingerprint,
}

impl Drive {
    pub fn describe(&self) -> String {
        format!("{} ({}, {}, {})", self.name, crate::human_bytes(self.size), self.kind.label(), self.node)
    }

    pub(crate) fn same_device(&self, other: &Drive) -> bool {
        self.id == other.id && self.fingerprint == other.fingerprint
    }
}

#[derive(Clone, Debug)]
pub struct Refusal {
    pub device: String,
    pub reasons: Vec<String>,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Refused to use {}: {}.", self.device, self.reasons.join("; "))
    }
}

#[derive(Clone, Debug)]
pub enum Verdict {
    Allowed(Drive),
    Refused(Refusal),
}

impl Verdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Verdict::Allowed(_))
    }

    pub(crate) fn refused(device: &str, reason: impl Into<String>) -> Verdict {
        Verdict::Refused(Refusal { device: device.to_string(), reasons: vec![reason.into()] })
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiskFacts {
    pub identifier: Option<String>,
    pub device_node: Option<String>,
    pub parent_whole_disk: Option<String>,
    pub whole_disk: Option<bool>,
    pub internal: Option<bool>,
    pub removable: Option<bool>,
    pub removable_media: Option<bool>,
    pub removable_or_external: Option<bool>,
    pub ejectable: Option<bool>,
    pub os_internal_media: Option<bool>,
    pub system_image: Option<bool>,
    pub virtual_or_physical: Option<String>,
    pub bus_protocol: Option<String>,
    pub content: Option<String>,
    pub apfs_container: bool,
    pub size: Option<u64>,
    pub block_size: Option<u64>,
    pub media_name: Option<String>,
    pub writable_media: Option<bool>,
    pub device_tree_path: Option<String>,
    pub registry_name: Option<String>,
}

fn get_bool(d: &Dictionary, k: &str) -> Option<bool> {
    d.get(k).and_then(Value::as_boolean)
}

fn get_str(d: &Dictionary, k: &str) -> Option<String> {
    d.get(k).and_then(Value::as_string).map(str::to_string)
}

fn get_u64(d: &Dictionary, k: &str) -> Option<u64> {
    d.get(k).and_then(|v| v.as_unsigned_integer().or_else(|| v.as_signed_integer().and_then(|i| u64::try_from(i).ok())))
}

pub(crate) fn parse_plist(bytes: &[u8]) -> Result<Value, String> {
    Value::from_reader(std::io::Cursor::new(bytes)).map_err(|e| format!("unreadable plist: {e}"))
}

pub fn facts_from_plist(bytes: &[u8]) -> Result<DiskFacts, String> {
    let value = parse_plist(bytes)?;
    let d = value.as_dictionary().ok_or("plist is not a dictionary")?;
    let content = get_str(d, "Content");
    let apfs_container = d.contains_key("APFSContainerReference")
        || d.contains_key("APFSPhysicalStores")
        || matches!(
            content.as_deref(),
            Some("Apple_APFS_Container") | Some("EF57347C-0000-11AA-AA11-00306543ECAC")
        );
    Ok(DiskFacts {
        identifier: get_str(d, "DeviceIdentifier"),
        device_node: get_str(d, "DeviceNode"),
        parent_whole_disk: get_str(d, "ParentWholeDisk"),
        whole_disk: get_bool(d, "WholeDisk"),
        internal: get_bool(d, "Internal"),
        removable: get_bool(d, "Removable"),
        removable_media: get_bool(d, "RemovableMedia"),
        removable_or_external: get_bool(d, "RemovableMediaOrExternalDevice"),
        ejectable: get_bool(d, "Ejectable"),
        os_internal_media: get_bool(d, "OSInternalMedia"),
        system_image: get_bool(d, "SystemImage"),
        virtual_or_physical: get_str(d, "VirtualOrPhysical"),
        bus_protocol: get_str(d, "BusProtocol"),
        content,
        apfs_container,
        size: get_u64(d, "Size").or_else(|| get_u64(d, "TotalSize")),
        block_size: get_u64(d, "DeviceBlockSize"),
        media_name: get_str(d, "MediaName"),
        writable_media: get_bool(d, "WritableMedia"),
        device_tree_path: get_str(d, "DeviceTreePath"),
        registry_name: get_str(d, "IORegistryEntryName"),
    })
}

#[derive(Clone, Debug, Default)]
pub struct SystemContext {
    pub protected: BTreeMap<String, String>,
    pub ram_disks: BTreeMap<String, u32>,
    pub image_disks: BTreeMap<String, u32>,
    pub uid: u32,
    pub volumes: BTreeMap<String, Vec<String>>,
}

pub fn parse_whole_id(input: &str) -> Result<String, String> {
    let s = input.trim();
    let s = s.strip_prefix("/dev/").unwrap_or(s);
    let s = s.strip_prefix('r').unwrap_or(s);
    let Some(num) = s.strip_prefix("disk") else {
        return Err(format!("\"{input}\" is not a disk name like disk4 or /dev/disk4"));
    };
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        if num.contains('s') && num.split('s').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
            return Err(format!("\"{input}\" is a partition; choose the whole disk"));
        }
        return Err(format!("\"{input}\" is not a disk name like disk4 or /dev/disk4"));
    }
    if num.len() > 1 && num.starts_with('0') {
        return Err(format!("\"{input}\" is not a canonical disk name"));
    }
    if num.len() > 6 {
        return Err(format!("\"{input}\" is not a disk name"));
    }
    Ok(format!("disk{num}"))
}

pub fn whole_of(dev: &str) -> Option<String> {
    let s = dev.strip_prefix("/dev/").unwrap_or(dev);
    let s = s.strip_prefix('r').unwrap_or(s);
    let rest = s.strip_prefix("disk")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let tail = &rest[digits.len()..];
    if !(tail.is_empty() || tail.starts_with('s')) {
        return None;
    }
    Some(format!("disk{digits}"))
}

pub fn is_system_mount(mount: &str) -> bool {
    mount == "/"
        || mount.starts_with("/System/")
        || mount == "/System"
        || mount.starts_with("/private/")
        || mount.starts_with("/usr/")
        || mount.starts_with("/Library/")
}

pub fn evaluate(requested: &str, facts: &DiskFacts, ctx: &SystemContext, policy: Policy) -> Verdict {
    let id = match parse_whole_id(requested) {
        Ok(id) => id,
        Err(reason) => return Verdict::refused(requested, reason),
    };
    let node = format!("/dev/{id}");
    let mut reasons: Vec<String> = Vec::new();

    if facts.identifier.as_deref() != Some(id.as_str()) {
        reasons.push("diskutil reported a different disk than the one asked for".into());
    }
    if facts.device_node.as_deref() != Some(node.as_str()) {
        reasons.push("device node does not match".into());
    }
    if facts.whole_disk != Some(true) || facts.parent_whole_disk.as_deref() != Some(id.as_str()) {
        reasons.push("not a whole disk".into());
    }
    if let Some(why) = ctx.protected.get(&id) {
        reasons.push(why.clone());
    }
    if facts.os_internal_media != Some(false) {
        reasons.push("macOS marks it as internal system media (or does not say)".into());
    }
    if facts.system_image == Some(true) {
        reasons.push("it is a macOS system image".into());
    }
    if facts.apfs_container {
        reasons.push("it is an APFS container".into());
    }
    match facts.internal {
        Some(false) => {}
        Some(true) => reasons.push("it is an internal disk".into()),
        None => reasons.push("macOS does not say whether it is internal".into()),
    }
    match facts.writable_media {
        Some(true) => {}
        Some(false) => reasons.push("the media is read-only (check the lock switch on SD cards)".into()),
        None => reasons.push("macOS does not say whether it is writable".into()),
    }
    let size = facts.size.unwrap_or(0);
    if size == 0 {
        reasons.push("its size is unknown".into());
    }
    let block_size = facts.block_size.unwrap_or(0);
    if !matches!(block_size, 512 | 1024 | 2048 | 4096) {
        reasons.push("its block size is unknown or unusual".into());
    }
    if size % block_size.max(1) != 0 {
        reasons.push("its size is not a whole number of blocks".into());
    }

    if facts.bus_protocol.as_deref().is_none_or(str::is_empty) {
        reasons.push("macOS does not say how the disk is connected".into());
    }
    let is_image = facts.bus_protocol.as_deref() == Some("Disk Image");
    let is_virtual = facts.virtual_or_physical.as_deref() == Some("Virtual");
    let mut kind = DriveKind::External;
    if is_image || is_virtual {
        let ram = ctx.ram_disks.get(&id) == Some(&ctx.uid);
        let file = ctx.image_disks.get(&id) == Some(&ctx.uid);
        if !is_image || !(ram || file) {
            reasons.push("it is a virtual disk or disk image, not a test disk you attached".into());
        } else if !policy.allow_ram_disks {
            reasons.push("it is a test disk; RAM disks and disk images are only allowed in debug mode".into());
        }
        if file && !ram && ctx.volumes.get(&id).is_some_and(|v| !v.is_empty()) {
            reasons.push("it is a disk image with mounted volumes; attach test images with -nomount".into());
        }
        kind = if file && !ram { DriveKind::DiskImage } else { DriveKind::RamDisk };
    } else {
        if facts.removable_or_external != Some(true) {
            reasons.push("macOS does not report it as removable or external".into());
        }
        if facts.removable_media == Some(true) || facts.removable == Some(true) {
            kind = DriveKind::Removable;
        }
    }

    if !reasons.is_empty() {
        return Verdict::Refused(Refusal { device: node, reasons });
    }

    let fingerprint = Fingerprint {
        size,
        block_size,
        media_name: facts.media_name.clone(),
        bus: facts.bus_protocol.clone(),
        tree_path: facts.device_tree_path.clone(),
        registry_name: facts.registry_name.clone(),
        kind,
    };
    let name = match kind {
        DriveKind::RamDisk => "RAM disk".to_string(),
        DriveKind::DiskImage => "Disk image".to_string(),
        _ => facts.media_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Unnamed drive".into()),
    };
    Verdict::Allowed(Drive {
        raw_node: format!("/dev/r{id}"),
        node,
        name: name.trim().to_string(),
        bus: facts.bus_protocol.clone().unwrap_or_default(),
        size,
        block_size,
        kind,
        large: size > LARGE_DRIVE_BYTES,
        volumes: ctx.volumes.get(&id).cloned().unwrap_or_default(),
        fingerprint,
        id,
    })
}

#[derive(Debug)]
pub struct Approved {
    drive: Drive,
    policy: Policy,
}

impl Approved {
    pub fn drive(&self) -> &Drive {
        &self.drive
    }

    pub fn policy(&self) -> Policy {
        self.policy
    }

    pub fn recheck(&self) -> Result<Drive, Error> {
        match check(&self.drive.id, self.policy) {
            Verdict::Allowed(d) if d.same_device(&self.drive) => Ok(d),
            Verdict::Allowed(_) => Err(Error::DriveChanged),
            Verdict::Refused(r) => Err(Error::Refused(r)),
        }
    }
}

pub fn approve(device: &str, policy: Policy) -> Result<Approved, Error> {
    match check(device, policy) {
        Verdict::Allowed(drive) => Ok(Approved { drive, policy }),
        Verdict::Refused(r) => Err(Error::Refused(r)),
    }
}

pub fn approve_drive(drive: &Drive, policy: Policy) -> Result<Approved, Error> {
    let approved = approve(&drive.id, policy)?;
    if !approved.drive.same_device(drive) {
        return Err(Error::DriveChanged);
    }
    Ok(approved)
}

pub fn check(device: &str, policy: Policy) -> Verdict {
    crate::sys::check(device, policy)
}

pub fn list(policy: Policy) -> Result<Vec<Drive>, Error> {
    crate::sys::list(policy)
}
