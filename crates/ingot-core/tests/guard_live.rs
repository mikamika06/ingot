#![cfg(target_os = "macos")]

mod common;

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use common::*;
use ingot_core::{AuthMode, Destination, DriveKind, Error, FlashOptions, Policy, Verdict, guard, image};
use plist::Value;

fn diskutil_plist(args: &[&str]) -> Value {
    let out = Command::new("/usr/sbin/diskutil").args(args).output().unwrap();
    assert!(out.status.success());
    Value::from_reader(std::io::Cursor::new(out.stdout)).unwrap()
}

fn system_disks_independently() -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let root = diskutil_plist(&["info", "-plist", "/"]);
    let d = root.as_dictionary().unwrap();
    set.insert(d.get("ParentWholeDisk").unwrap().as_string().unwrap().to_string());
    for s in d.get("APFSPhysicalStores").and_then(Value::as_array).cloned().unwrap_or_default() {
        let sid = s.as_dictionary().unwrap().get("APFSPhysicalStore").unwrap().as_string().unwrap().to_string();
        set.insert(guard::whole_of(&sid).unwrap());
    }
    let internal = diskutil_plist(&["list", "-plist", "internal"]);
    for w in internal.as_dictionary().unwrap().get("WholeDisks").unwrap().as_array().unwrap() {
        set.insert(w.as_string().unwrap().to_string());
    }
    set
}

#[test]
fn real_internal_and_system_disks_are_refused_read_only() {
    let system = system_disks_independently();
    assert!(system.contains("disk0"), "expected disk0 among {system:?}");
    for id in &system {
        for form in [id.clone(), format!("/dev/{id}"), format!("/dev/r{id}")] {
            for policy in [Policy::default(), Policy { allow_ram_disks: true }] {
                let v = guard::check(&form, policy);
                assert!(!v.is_allowed(), "{form} must be refused, got {v:?}");
                assert!(matches!(guard::approve(&form, policy), Err(Error::Refused(_))));
            }
        }
    }
    match guard::check("/dev/disk0", Policy { allow_ram_disks: true }) {
        Verdict::Refused(r) => {
            assert!(r.reasons.iter().any(|x| x.contains("internal disk")), "{r}");
            assert!(r.reasons.len() >= 2, "{r}");
        }
        Verdict::Allowed(_) => panic!("disk0 allowed"),
    }
    for p in ["disk0s1", "disk0s2", "/dev/disk3s1s1", "disk999", "../disk0", "/dev/../dev/disk0"] {
        assert!(!guard::check(p, Policy { allow_ram_disks: true }).is_allowed(), "{p}");
    }
}

#[test]
fn listing_never_contains_system_disks() {
    let system = system_disks_independently();
    for policy in [Policy::default(), Policy { allow_ram_disks: true }] {
        for d in guard::list(policy).unwrap() {
            assert!(!system.contains(&d.id), "{} listed", d.id);
            if !policy.allow_ram_disks {
                assert_ne!(d.kind, DriveKind::RamDisk);
            }
        }
    }
}

#[test]
fn file_destination_refuses_device_paths() {
    for p in ["/dev/disk0", "/dev/rdisk0", "/dev/disk3", "/dev/null", "/dev"] {
        assert!(Destination::file(p).is_err(), "{p}");
    }
    let dir = out_dir("devlinks");
    let link = dir.join("disk0-link.img");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink("/dev/disk0", &link).unwrap();
    assert!(Destination::file(&link).is_err());
    let dirlink = dir.join("devdir");
    let _ = std::fs::remove_file(&dirlink);
    std::os::unix::fs::symlink("/dev", &dirlink).unwrap();
    assert!(Destination::file(dirlink.join("disk0")).is_err());
    assert!(Destination::file(dirlink.join("newfile.img")).is_err());
}

#[test]
fn symlink_swapped_in_after_the_check_is_not_followed() {
    let raw = images_dir().join("swap.img");
    make_image(&raw, 1 << 20, 71);
    let dir = out_dir("swap");
    let target = dir.join("out.img");
    let _ = std::fs::remove_file(&target);
    let dest = Destination::file(&target).unwrap();
    std::os::unix::fs::symlink("/dev/disk0", &target).unwrap();
    let info = image::inspect(&raw).unwrap();
    let cancel = AtomicBool::new(false);
    let e = ingot_core::flash(&info, &dest, &FlashOptions::default(), &cancel, &mut |_| {}).unwrap_err();
    assert!(matches!(e, Error::Refused(_) | Error::Io { .. }), "{e}");
    std::fs::remove_file(&target).unwrap();
}

#[test]
fn ram_disk_only_in_debug_mode() {
    let disk = RamDisk::new(1 << 20);
    assert!(!guard::check(&disk.node, Policy::default()).is_allowed());
    match guard::check(&disk.node, Policy { allow_ram_disks: true }) {
        Verdict::Allowed(d) => {
            assert_eq!(d.kind, DriveKind::RamDisk);
            assert_eq!(d.size, 1 << 20);
        }
        Verdict::Refused(r) => panic!("{r}"),
    }
    assert!(guard::list(Policy { allow_ram_disks: true }).unwrap().iter().any(|d| d.id == disk.id()));
    assert!(!guard::list(Policy::default()).unwrap().iter().any(|d| d.id == disk.id()));
}

#[test]
fn ram_disk_is_writable_without_privilege() {
    let disk = RamDisk::new(2 << 20);
    let meta = std::fs::metadata(&disk.raw).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert_eq!(meta.uid(), unsafe { libc::getuid() });
    let raw = images_dir().join("noauth.img");
    make_image(&raw, 1 << 20, 81);
    let info = image::inspect(&raw).unwrap();
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    let cancel = AtomicBool::new(false);
    let opts = FlashOptions { auth: AuthMode::Never, eject: false, ..Default::default() };
    ingot_core::flash(&info, &Destination::device(approved), &opts, &cancel, &mut |_| {}).unwrap();
    assert_eq!(disk.read_prefix(1 << 20), std::fs::read(&raw).unwrap());
}

#[test]
fn detached_drive_is_noticed_before_writing() {
    let disk = RamDisk::new(5 << 20);
    let approved = guard::approve(&disk.node, Policy { allow_ram_disks: true }).unwrap();
    let node = disk.node.clone();
    drop(disk);
    let raw = images_dir().join("gone.img");
    make_image(&raw, 4096, 91);
    let info = image::inspect(&raw).unwrap();
    let cancel = AtomicBool::new(false);
    let e = ingot_core::flash(&info, &Destination::device(approved), &FlashOptions::default(), &cancel, &mut |_| {})
        .unwrap_err();
    assert!(matches!(e, Error::Refused(_) | Error::DriveChanged), "{node}: {e}");
}

#[test]
fn another_disk_reusing_the_same_node_is_refused() {
    let first = RamDisk::new(3 << 20);
    let approved = guard::approve(&first.node, Policy { allow_ram_disks: true }).unwrap();
    let node = first.node.clone();
    drop(first);
    let second = RamDisk::new(4 << 20);
    let raw = images_dir().join("reuse.img");
    make_image(&raw, 4096, 92);
    let info = image::inspect(&raw).unwrap();
    let cancel = AtomicBool::new(false);
    let e = ingot_core::flash(&info, &Destination::device(approved), &FlashOptions::default(), &cancel, &mut |_| {})
        .unwrap_err();
    assert!(matches!(e, Error::Refused(_) | Error::DriveChanged), "{node} then {}: {e}", second.node);
    let mut head = vec![0u8; 4096];
    use std::os::unix::fs::FileExt;
    std::fs::File::open(&second.node).unwrap().read_exact_at(&mut head, 0).unwrap();
    assert!(head.iter().all(|&b| b == 0), "the new disk must be untouched");
}
