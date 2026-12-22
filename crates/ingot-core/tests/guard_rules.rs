use std::collections::BTreeMap;

use ingot_core::guard::{self, DiskFacts, DriveKind, Policy, SystemContext, Verdict};

fn fixture(name: &str) -> DiskFacts {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap();
    guard::facts_from_plist(&bytes).unwrap()
}

fn empty_ctx() -> SystemContext {
    SystemContext { uid: 501, ..Default::default() }
}

fn debug() -> Policy {
    Policy { allow_ram_disks: true }
}

fn reasons(v: &Verdict) -> Vec<String> {
    match v {
        Verdict::Allowed(_) => vec![],
        Verdict::Refused(r) => r.reasons.clone(),
    }
}

#[test]
fn internal_disk_is_refused_even_without_system_context() {
    let facts = fixture("internal-disk0.plist");
    let v = guard::evaluate("disk0", &facts, &empty_ctx(), debug());
    assert!(!v.is_allowed());
    assert!(reasons(&v).iter().any(|r| r.contains("internal disk")));
}

#[test]
fn internal_disk_is_refused_with_protection() {
    let facts = fixture("internal-disk0.plist");
    let mut ctx = empty_ctx();
    ctx.protected.insert("disk0".into(), "it is the physical disk under the running system".into());
    let v = guard::evaluate("/dev/rdisk0", &facts, &ctx, debug());
    assert!(!v.is_allowed());
    assert!(reasons(&v).len() >= 3);
}

#[test]
fn apfs_container_is_refused() {
    let facts = fixture("apfs-container-disk3.plist");
    assert!(facts.apfs_container);
    let v = guard::evaluate("disk3", &facts, &empty_ctx(), debug());
    assert!(!v.is_allowed());
    assert!(reasons(&v).iter().any(|r| r.contains("APFS container")));
}

#[test]
fn usb_stick_is_allowed() {
    let facts = fixture("usb-stick-disk6.synthetic.plist");
    match guard::evaluate("disk6", &facts, &empty_ctx(), Policy::default()) {
        Verdict::Allowed(d) => {
            assert_eq!(d.id, "disk6");
            assert_eq!(d.node, "/dev/disk6");
            assert_eq!(d.raw_node, "/dev/rdisk6");
            assert_eq!(d.kind, DriveKind::Removable);
            assert!(!d.large);
        }
        Verdict::Refused(r) => panic!("refused: {r}"),
    }
}

#[test]
fn usb_stick_refused_when_any_safety_fact_is_wrong_or_missing() {
    let base = fixture("usb-stick-disk6.synthetic.plist");
    let cases: Vec<(&str, Box<dyn Fn(&mut DiskFacts)>)> = vec![
        ("internal", Box::new(|f| f.internal = Some(true))),
        ("internal unknown", Box::new(|f| f.internal = None)),
        ("not removable or external", Box::new(|f| f.removable_or_external = Some(false))),
        ("removable unknown", Box::new(|f| f.removable_or_external = None)),
        ("read only", Box::new(|f| f.writable_media = Some(false))),
        ("writable unknown", Box::new(|f| f.writable_media = None)),
        ("partition", Box::new(|f| f.whole_disk = Some(false))),
        ("other parent", Box::new(|f| f.parent_whole_disk = Some("disk0".into()))),
        ("other identifier", Box::new(|f| f.identifier = Some("disk0".into()))),
        ("other node", Box::new(|f| f.device_node = Some("/dev/disk0".into()))),
        ("os internal", Box::new(|f| f.os_internal_media = Some(true))),
        ("os internal unknown", Box::new(|f| f.os_internal_media = None)),
        ("system image", Box::new(|f| f.system_image = Some(true))),
        ("apfs", Box::new(|f| f.apfs_container = true)),
        ("virtual", Box::new(|f| f.virtual_or_physical = Some("Virtual".into()))),
        ("disk image", Box::new(|f| f.bus_protocol = Some("Disk Image".into()))),
        ("no size", Box::new(|f| f.size = None)),
        ("zero size", Box::new(|f| f.size = Some(0))),
        ("odd block", Box::new(|f| f.block_size = Some(520))),
        ("no block", Box::new(|f| f.block_size = None)),
        ("ragged size", Box::new(|f| f.size = Some(30752636928 + 100))),
    ];
    for (name, mutate) in cases {
        let mut f = base.clone();
        mutate(&mut f);
        let v = guard::evaluate("disk6", &f, &empty_ctx(), debug());
        assert!(!v.is_allowed(), "case {name} should be refused");
    }
}

#[test]
fn protected_usb_disk_is_refused() {
    let facts = fixture("usb-stick-disk6.synthetic.plist");
    let mut ctx = empty_ctx();
    ctx.protected.insert("disk6".into(), "it holds your home folder".into());
    let v = guard::evaluate("disk6", &facts, &ctx, Policy::default());
    assert_eq!(reasons(&v), vec!["it holds your home folder".to_string()]);
}

#[test]
fn large_drive_is_flagged() {
    let mut facts = fixture("usb-stick-disk6.synthetic.plist");
    facts.size = Some(2_000_398_934_016);
    match guard::evaluate("disk6", &facts, &empty_ctx(), Policy::default()) {
        Verdict::Allowed(d) => assert!(d.large),
        Verdict::Refused(r) => panic!("refused: {r}"),
    }
}

#[test]
fn ram_disk_needs_debug_policy_and_ownership() {
    let facts = fixture("ramdisk-disk5.plist");
    let mut ctx = empty_ctx();
    assert!(!guard::evaluate("disk5", &facts, &ctx, debug()).is_allowed(), "not known as a RAM disk");
    ctx.ram_disks = BTreeMap::from([("disk5".to_string(), 0u32)]);
    assert!(!guard::evaluate("disk5", &facts, &ctx, debug()).is_allowed(), "owned by someone else");
    ctx.ram_disks = BTreeMap::from([("disk5".to_string(), 501u32)]);
    assert!(!guard::evaluate("disk5", &facts, &ctx, Policy::default()).is_allowed(), "debug off");
    match guard::evaluate("disk5", &facts, &ctx, debug()) {
        Verdict::Allowed(d) => assert_eq!(d.kind, DriveKind::RamDisk),
        Verdict::Refused(r) => panic!("refused: {r}"),
    }
}

#[test]
fn attached_image_file_needs_debug_policy_ownership_and_no_mounts() {
    let facts = fixture("ramdisk-disk5.plist");
    let mut ctx = empty_ctx();
    ctx.image_disks = BTreeMap::from([("disk5".to_string(), 0u32)]);
    assert!(!guard::evaluate("disk5", &facts, &ctx, debug()).is_allowed(), "owned by someone else");
    ctx.image_disks = BTreeMap::from([("disk5".to_string(), 501u32)]);
    assert!(!guard::evaluate("disk5", &facts, &ctx, Policy::default()).is_allowed(), "debug off");
    match guard::evaluate("disk5", &facts, &ctx, debug()) {
        Verdict::Allowed(d) => assert_eq!(d.kind, DriveKind::DiskImage),
        Verdict::Refused(r) => panic!("refused: {r}"),
    }
    ctx.volumes = BTreeMap::from([("disk5".to_string(), vec!["/Volumes/Data".to_string()])]);
    assert!(!guard::evaluate("disk5", &facts, &ctx, debug()).is_allowed(), "mounted image");
}

#[test]
fn disk_names_are_parsed_strictly() {
    for ok in ["disk4", "/dev/disk4", "/dev/rdisk4", "rdisk4", "disk0", " disk12 "] {
        assert!(guard::parse_whole_id(ok).is_ok(), "{ok}");
    }
    for bad in [
        "", "disk", "disk4s1", "/dev/disk4s1", "disk04", "/dev/../dev/disk0", "/dev//disk0", "rrdisk4", "disk-1",
        "disk4 ", "/tmp/disk4", "/dev/sda", "\\\\.\\PhysicalDrive0", "disk9999999",
    ] {
        let parsed = guard::parse_whole_id(bad);
        if bad == "disk4 " {
            assert!(parsed.is_ok());
            continue;
        }
        assert!(parsed.is_err(), "{bad:?} should be rejected, got {parsed:?}");
    }
    assert!(guard::parse_whole_id("disk4s1").unwrap_err().contains("partition"));
}

#[test]
fn whole_disk_of_partitions() {
    assert_eq!(guard::whole_of("/dev/disk3s1s1").as_deref(), Some("disk3"));
    assert_eq!(guard::whole_of("disk0s2").as_deref(), Some("disk0"));
    assert_eq!(guard::whole_of("/dev/rdisk7").as_deref(), Some("disk7"));
    assert_eq!(guard::whole_of("map auto_home"), None);
    assert_eq!(guard::whole_of("devfs"), None);
    assert_eq!(guard::whole_of("disk"), None);
    assert_eq!(guard::whole_of("disk3x"), None);
}

#[test]
fn system_mount_points() {
    for m in ["/", "/System/Volumes/Data", "/System/Volumes/Preboot", "/private/var/vm", "/Library/Developer/X"] {
        assert!(guard::is_system_mount(m), "{m}");
    }
    for m in ["/Volumes/UNTITLED", "/Volumes/boot", "/Users/me/mnt"] {
        assert!(!guard::is_system_mount(m), "{m}");
    }
}

#[test]
fn unknown_connection_is_refused() {
    let mut facts = fixture("usb-stick-disk6.synthetic.plist");
    assert!(guard::evaluate("disk6", &facts, &empty_ctx(), Policy::default()).is_allowed());
    facts.bus_protocol = None;
    let v = guard::evaluate("disk6", &facts, &empty_ctx(), Policy::default());
    assert!(!v.is_allowed());
    assert!(reasons(&v).iter().any(|r| r.contains("connected")), "{:?}", reasons(&v));
    facts.bus_protocol = Some(String::new());
    assert!(!guard::evaluate("disk6", &facts, &empty_ctx(), Policy::default()).is_allowed());
}
