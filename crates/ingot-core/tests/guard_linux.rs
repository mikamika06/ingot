#![cfg(target_os = "linux")]

use std::path::Path;

use ingot_core::linux::{self, Anchor, Capture, PathFact, PathStat, Snapshot, SysEntry};
use ingot_core::{DriveKind, Policy, Verdict, guard};
use serde_json::{Map, Value, json};

const DEBUG: Policy = Policy { allow_ram_disks: true };
const NVME_PATH: &str = "/sys/devices/pci0000:00/0000:00:06.0/0000:01:00.0/nvme/nvme0/nvme0n1";
const USB_PATH: &str = "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb";
const USB_HDD_PATH: &str = "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-2/2-2:1.0/host7/target7:0:0/7:0:0:0/block/sdc";
const SATA_PATH: &str = "/sys/devices/pci0000:00/0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0/block/sda";
const SD_PATH: &str = "/sys/devices/pci0000:00/0000:00:1e.6/mmc_host/mmc0/mmc0:aaaa/block/mmcblk0";
const EMMC_PATH: &str = "/sys/devices/platform/soc/fe340000.mmc/mmc_host/mmc1/mmc1:0001/block/mmcblk1";

fn dev_text(d: (u32, u32)) -> String {
    format!("{}:{}", d.0, d.1)
}

#[derive(Clone)]
struct Machine {
    cap: Capture,
    top: Vec<Value>,
}

impl Machine {
    fn new(uid: u32) -> Machine {
        let cap = Capture { uid, swaps: "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n".into(), ..Default::default() };
        Machine { cap, top: Vec::new() }
    }

    #[allow(clippy::too_many_arguments)]
    fn disk(
        &mut self,
        name: &str,
        dev: (u32, u32),
        size: u64,
        rm: bool,
        hotplug: bool,
        tran: Option<&str>,
        path: &str,
        vendor: &str,
        model: &str,
    ) {
        self.cap.sys.insert(
            name.into(),
            SysEntry {
                dev: Some(dev_text(dev)),
                removable: Some(if rm { "1" } else { "0" }.into()),
                ro: Some("0".into()),
                size: Some((size / 512).to_string()),
                logical_block_size: Some("512".into()),
                device_path: Some(path.into()),
                ..Default::default()
            },
        );
        let kind = if name.starts_with("loop") {
            "loop"
        } else if name.starts_with("sr") {
            "rom"
        } else {
            "disk"
        };
        self.top.push(json!({
            "name": name, "kname": name, "maj:min": dev_text(dev), "type": kind, "size": size, "rm": rm,
            "hotplug": hotplug, "ro": false, "tran": tran, "vendor": vendor, "model": model, "serial": "SER1",
            "log-sec": 512, "fstype": null, "uuid": null, "label": null, "pkname": null
        }));
    }

    fn part(&mut self, disk: &str, name: &str, dev: (u32, u32), size: u64, fstype: Option<&str>, uuid: Option<&str>) {
        let path = format!("{}/{name}", self.cap.sys[disk].device_path.clone().unwrap());
        self.cap.sys.insert(
            name.into(),
            SysEntry {
                dev: Some(dev_text(dev)),
                partition: true,
                parent: Some(disk.into()),
                ro: Some("0".into()),
                size: Some((size / 512).to_string()),
                device_path: Some(path),
                ..Default::default()
            },
        );
        let child = json!({
            "name": name, "kname": name, "maj:min": dev_text(dev), "type": "part", "size": size, "rm": false,
            "hotplug": false, "ro": false, "tran": null, "vendor": null, "model": null, "serial": null,
            "log-sec": 512, "fstype": fstype, "uuid": uuid, "label": null, "pkname": disk
        });
        let parent = self.lsblk_entry(disk);
        let children = parent.entry("children").or_insert_with(|| Value::Array(Vec::new()));
        children.as_array_mut().unwrap().push(child);
    }

    fn virtual_dev(&mut self, name: &str, dev: (u32, u32), kind: &str, slaves: &[&str], fstype: Option<&str>) {
        self.cap.sys.insert(
            name.into(),
            SysEntry {
                dev: Some(dev_text(dev)),
                removable: Some("0".into()),
                ro: Some("0".into()),
                size: Some("2048".into()),
                logical_block_size: Some("512".into()),
                device_path: Some(format!("/sys/devices/virtual/block/{name}")),
                slaves: slaves.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
        );
        for s in slaves {
            self.cap.sys.get_mut(*s).unwrap().holders.push(name.into());
        }
        self.top.push(json!({
            "name": name, "kname": name, "maj:min": dev_text(dev), "type": kind, "size": 1048576, "rm": false,
            "hotplug": false, "ro": false, "tran": null, "vendor": null, "model": null, "serial": null,
            "log-sec": 512, "fstype": fstype, "uuid": null, "label": null, "pkname": null
        }));
    }

    fn lsblk_entry(&mut self, kname: &str) -> &mut Map<String, Value> {
        fn find<'a>(items: &'a mut [Value], kname: &str) -> Option<&'a mut Map<String, Value>> {
            for v in items.iter_mut() {
                let o = v.as_object_mut().unwrap();
                if o.get("kname").and_then(Value::as_str) == Some(kname) {
                    return Some(o);
                }
                if let Some(Value::Array(c)) = o.get_mut("children")
                    && let Some(found) = find(c, kname)
                {
                    return Some(found);
                }
            }
            None
        }
        find(&mut self.top, kname).unwrap()
    }

    fn sys(&mut self, name: &str) -> &mut SysEntry {
        self.cap.sys.get_mut(name).unwrap()
    }

    fn mount(&mut self, dev: (u32, u32), point: &str, fstype: &str, source: &str, opts: &str) {
        let id = 20 + self.cap.mountinfo.lines().count();
        self.cap.mountinfo.push_str(&format!(
            "{id} 1 {} / {point} rw,relatime shared:{id} - {fstype} {source} {opts}\n",
            dev_text(dev)
        ));
    }

    fn path(&mut self, path: &str, dev: (u32, u32), kind: &str, uid: u32) {
        let st = PathStat { dev, rdev: (0, 0), ino: 7, uid, kind: kind.into(), real: Some(path.into()) };
        self.cap.paths.insert(path.into(), PathFact::Found(st));
    }

    fn node(&mut self, path: &str, rdev: (u32, u32)) {
        let st = PathStat { dev: (0, 5), rdev, ino: 9, uid: 0, kind: "block".into(), real: Some(path.into()) };
        self.cap.paths.insert(path.into(), PathFact::Found(st));
    }

    fn anchor(&mut self, label: &str, path: &str, may_be_missing: bool, may_be_fuse: bool) {
        self.cap.anchors.push(Anchor { label: label.into(), path: path.into(), may_be_missing, may_be_fuse });
    }

    fn swap(&mut self, path: &str, partition: bool) {
        let kind = if partition { "partition" } else { "file" };
        self.cap.swaps.push_str(&format!("{path}                          {kind}\t8388604\t0\t-2\n"));
    }

    fn capture(&self) -> Capture {
        let mut c = self.cap.clone();
        c.lsblk = json!({ "blockdevices": self.top }).to_string();
        c
    }

    fn snap(&self) -> Snapshot {
        linux::build_snapshot(&self.capture()).unwrap()
    }

    fn snap_err(&self) -> String {
        linux::build_snapshot(&self.capture()).unwrap_err()
    }
}

fn laptop() -> Machine {
    let mut m = Machine::new(1000);
    m.disk("nvme0n1", (259, 0), 512_110_190_592, false, false, Some("nvme"), NVME_PATH, "", "Samsung SSD 980 PRO 512GB");
    m.part("nvme0n1", "nvme0n1p1", (259, 1), 1_073_741_824, Some("vfat"), Some("AAAA-BBBB"));
    m.part("nvme0n1", "nvme0n1p2", (259, 2), 500_000_000_000, Some("ext4"), Some("root-uuid"));
    m.part("nvme0n1", "nvme0n1p3", (259, 3), 8_589_934_592, Some("swap"), None);
    m.disk("sdb", (8, 16), 32_010_928_128, true, true, Some("usb"), USB_PATH, "SanDisk", "Cruzer  Blade");
    m.part("sdb", "sdb1", (8, 17), 32_009_879_552, Some("vfat"), Some("1234-5678"));
    m.mount((259, 2), "/", "ext4", "/dev/nvme0n1p2", "rw,errors=remount-ro");
    m.mount((259, 1), "/boot/efi", "vfat", "/dev/nvme0n1p1", "rw");
    m.mount((0, 5), "/dev", "devtmpfs", "udev", "rw");
    m.mount((0, 22), "/proc", "proc", "proc", "rw");
    m.mount((0, 23), "/sys", "sysfs", "sysfs", "rw");
    m.mount((0, 25), "/run", "tmpfs", "tmpfs", "rw");
    m.mount((0, 60), "/run/user/1000/doc", "fuse.portal", "portal", "rw");
    m.mount((0, 61), "/var/lib/lxcfs", "fuse.lxcfs", "lxcfs", "rw");
    m.mount((8, 17), "/media/me/STICK", "vfat", "/dev/sdb1", "rw");
    m.swap("/dev/nvme0n1p3", true);
    m.node("/dev/nvme0n1p3", (259, 3));
    m.path("/", (259, 2), "dir", 0);
    m.path("/home/me", (259, 2), "dir", 1000);
    m.path("/proc/self/exe", (259, 2), "file", 0);
    m.anchor("the running system (/)", "/", false, false);
    m.anchor("your home folder", "/home/me", true, false);
    m.anchor("this program", "/proc/self/exe", false, false);
    m
}

fn reasons(v: &Verdict) -> Vec<String> {
    match v {
        Verdict::Allowed(_) => Vec::new(),
        Verdict::Refused(r) => r.reasons.clone(),
    }
}

fn refused_because(snap: &Snapshot, dev: &str, policy: Policy, needle: &str) {
    let v = linux::evaluate(dev, snap, policy);
    assert!(!v.is_allowed(), "{dev} must be refused");
    let r = reasons(&v);
    assert!(r.iter().any(|x| x.contains(needle)), "{dev}: expected a reason with {needle:?}, got {r:?}");
}

fn allowed(snap: &Snapshot, dev: &str, policy: Policy) -> ingot_core::Drive {
    match linux::evaluate(dev, snap, policy) {
        Verdict::Allowed(d) => d,
        Verdict::Refused(r) => panic!("{dev} refused: {r}"),
    }
}

#[test]
fn usb_stick_is_allowed_and_the_system_disk_is_refused() {
    let snap = laptop().snap();
    let d = allowed(&snap, "sdb", Policy::default());
    assert_eq!(d.id, "sdb");
    assert_eq!(d.node, "/dev/sdb");
    assert_eq!(d.raw_node, "/dev/sdb");
    assert_eq!(d.name, "SanDisk Cruzer Blade");
    assert_eq!(d.bus, "USB");
    assert_eq!(d.kind, DriveKind::Removable);
    assert_eq!(d.size, 32_010_928_128);
    assert_eq!(d.block_size, 512);
    assert!(!d.large);
    assert_eq!(d.volumes, vec!["/media/me/STICK".to_string()]);
    refused_because(&snap, "nvme0n1", DEBUG, "it holds the running system (/)");
    refused_because(&snap, "nvme0n1", DEBUG, "not a removable, USB or SD card drive");
    let r = reasons(&linux::evaluate("nvme0n1", &snap, DEBUG));
    assert!(r.iter().any(|x| x.contains("swap") || x.contains("/boot/efi") || x.contains("running system")), "{r:?}");
    assert_eq!(snap.protected.get("nvme0n1").map(String::as_str), Some("it holds the running system (/)"));
    for policy in [Policy::default(), DEBUG] {
        let ids: Vec<String> = linux::list_from(&snap, policy).into_iter().map(|d| d.id).collect();
        assert_eq!(ids, vec!["sdb".to_string()]);
    }
}

#[test]
fn every_name_form_is_checked() {
    let snap = laptop().snap();
    for ok in ["sdb", "/dev/sdb", " sdb ", " /dev/sdb"] {
        assert!(linux::evaluate(ok, &snap, Policy::default()).is_allowed(), "{ok:?}");
    }
    for part in ["sdb1", "/dev/sdb1"] {
        refused_because(&snap, part, DEBUG, "partition; choose the whole disk /dev/sdb");
    }
    for bad in [
        "", "/dev/", "../sdb", "/dev/../dev/sdb", "/dev//sdb", "/dev/disk/by-id/usb-SanDisk", "SDB", "sdb;rm", "sd b",
        "/tmp/sdb", "disk4", "/dev/disk4", "sdz", "\\\\.\\PhysicalDrive1",
    ] {
        assert!(!linux::evaluate(bad, &snap, DEBUG).is_allowed(), "{bad:?} must be refused");
    }
    for form in ["nvme0n1", "/dev/nvme0n1", "nvme0n1p1", "/dev/nvme0n1p2", "nvme0n1p3", "/dev/nvme0n1p3"] {
        assert!(!linux::evaluate(form, &snap, DEBUG).is_allowed(), "{form}");
    }
    assert!(linux::parse_name("/dev/sdb").is_ok());
    assert!(linux::parse_name("/dev/mapper/root").is_err());
}

#[test]
fn every_wrong_or_missing_safety_fact_refuses_the_stick() {
    type Mutation = Box<dyn Fn(&mut Machine)>;
    let cases: Vec<(&str, Mutation)> = vec![
        ("read-only", Box::new(|m| m.sys("sdb").ro = Some("1".into()))),
        ("read-only by lsblk", Box::new(|m| {
            m.lsblk_entry("sdb").insert("ro".into(), json!(true));
        })),
        ("writable unknown", Box::new(|m| m.sys("sdb").ro = None)),
        ("removable disagrees", Box::new(|m| m.sys("sdb").removable = Some("0".into()))),
        ("removable unknown", Box::new(|m| m.sys("sdb").removable = None)),
        ("size disagrees", Box::new(|m| m.sys("sdb").size = Some("1000".into()))),
        ("size unknown", Box::new(|m| m.sys("sdb").size = None)),
        ("size zero", Box::new(|m| {
            m.sys("sdb").size = Some("0".into());
            m.lsblk_entry("sdb").insert("size".into(), json!(0));
        })),
        ("block size unusual", Box::new(|m| {
            m.sys("sdb").logical_block_size = Some("520".into());
            m.lsblk_entry("sdb").insert("log-sec".into(), json!(520));
        })),
        ("block size disagrees", Box::new(|m| m.sys("sdb").logical_block_size = Some("4096".into()))),
        ("block size unknown", Box::new(|m| m.sys("sdb").logical_block_size = None)),
        ("device number disagrees", Box::new(|m| {
            m.lsblk_entry("sdb").insert("maj:min".into(), json!("8:32"));
        })),
        ("transport disagrees", Box::new(|m| {
            m.lsblk_entry("sdb").insert("tran".into(), json!("sata"));
        })),
        ("lsblk calls it a partition", Box::new(|m| {
            m.lsblk_entry("sdb").insert("type".into(), json!("part"));
        })),
        ("held by device-mapper", Box::new(|m| m.sys("sdb1").holders = vec!["dm-3".into()])),
        ("held directly", Box::new(|m| m.sys("sdb").holders = vec!["md0".into()])),
        ("internal sata disk", Box::new(|m| {
            m.sys("sdb").removable = Some("0".into());
            m.sys("sdb").device_path = Some(SATA_PATH.into());
            let e = m.lsblk_entry("sdb");
            e.insert("rm".into(), json!(false));
            e.insert("hotplug".into(), json!(false));
            e.insert("tran".into(), json!("sata"));
        })),
        ("no device path", Box::new(|m| m.sys("sdb").device_path = None)),
        ("virtual device", Box::new(|m| {
            m.sys("sdb").device_path = Some("/sys/devices/virtual/block/sdb".into());
            m.lsblk_entry("sdb").insert("tran".into(), Value::Null);
        })),
    ];
    for (name, mutate) in cases {
        let mut m = laptop();
        mutate(&mut m);
        let snap = m.snap();
        let v = linux::evaluate("sdb", &snap, DEBUG);
        assert!(!v.is_allowed(), "case {name:?} must be refused");
        assert!(!linux::list_from(&snap, DEBUG).iter().any(|d| d.id == "sdb"), "case {name:?} listed");
    }
    let mut m = laptop();
    m.sys("sdb").ro = Some("1".into());
    refused_because(&m.snap(), "sdb", DEBUG, "lock switch");
    let mut m = laptop();
    m.sys("sdb1").holders = vec!["dm-3".into()];
    refused_because(&m.snap(), "sdb", DEBUG, "in use by dm-3");
}

#[test]
fn lsblk_values_as_strings_from_old_versions_are_understood() {
    let mut m = laptop();
    let e = m.lsblk_entry("sdb");
    for (k, v) in [("rm", "1"), ("hotplug", "1"), ("ro", "0"), ("size", "32010928128"), ("log-sec", "512")] {
        e.insert(k.into(), json!(v));
    }
    assert!(linux::evaluate("sdb", &m.snap(), Policy::default()).is_allowed());
}

#[test]
fn home_program_and_swap_file_on_a_stick_protect_it() {
    let mut m = laptop();
    m.path("/home/me", (8, 17), "dir", 1000);
    refused_because(&m.snap(), "sdb", DEBUG, "it holds your home folder");

    let mut m = laptop();
    m.path("/proc/self/exe", (8, 17), "file", 1000);
    refused_because(&m.snap(), "sdb", DEBUG, "it holds this program");

    let mut m = laptop();
    m.swap("/media/me/STICK/swapfile", false);
    m.path("/media/me/STICK/swapfile", (8, 17), "file", 0);
    refused_because(&m.snap(), "sdb", DEBUG, "it holds swap space (/media/me/STICK/swapfile)");

    let mut m = laptop();
    m.swap("/dev/sdb1", true);
    m.node("/dev/sdb1", (8, 17));
    refused_because(&m.snap(), "sdb", DEBUG, "swap space (/dev/sdb1)");

    let mut m = laptop();
    m.mount((8, 17), "/var/lib/docker", "ext4", "/dev/sdb1", "rw");
    refused_because(&m.snap(), "sdb", DEBUG, "it holds the system mount /var/lib/docker");

    let mut m = laptop();
    m.mount((8, 17), "/home", "ext4", "/dev/sdb1", "rw");
    refused_because(&m.snap(), "sdb", DEBUG, "it holds the system mount /home");
}

#[test]
fn missing_home_is_fine_but_unknown_facts_fail_closed() {
    let mut m = laptop();
    m.cap.paths.insert("/home/me".into(), PathFact::Missing);
    assert!(linux::evaluate("sdb", &m.snap(), Policy::default()).is_allowed());

    let mut m = laptop();
    m.cap.paths.insert("/home/me".into(), PathFact::Failed("Permission denied".into()));
    assert!(m.snap_err().contains("your home folder"));

    let mut m = laptop();
    m.cap.paths.remove("/");
    assert!(m.snap_err().contains("running system"));

    let mut m = laptop();
    m.cap.paths.insert("/proc/self/exe".into(), PathFact::Missing);
    assert!(m.snap_err().contains("this program"));

    let mut m = laptop();
    m.swap("/swap.img", false);
    m.cap.paths.insert("/swap.img".into(), PathFact::Missing);
    assert!(m.snap_err().contains("swap"));

    let mut m = laptop();
    m.cap.swaps = "Something else\n/dev/x partition 1 0 -2\n".into();
    assert!(m.snap_err().contains("/proc/swaps"));

    let mut m = laptop();
    m.cap.mountinfo.push_str("garbage line without separator\n");
    assert!(m.snap_err().contains("mount table"));

    let mut m = laptop();
    m.cap.mountinfo.clear();
    assert!(m.snap_err().contains("mount table"));

    let mut m = laptop();
    m.cap.lsblk = "not json".into();
    assert!(linux::build_snapshot(&m.cap).unwrap_err().contains("lsblk"));

    let mut m = laptop();
    m.sys("nvme0n1p2").dev = None;
    assert!(m.snap_err().contains("nvme0n1p2"));

    let mut m = laptop();
    m.sys("sdb1").parent = Some("sdq".into());
    assert!(m.snap_err().contains("sdb1"));

    let mut m = laptop();
    m.mount((259, 9), "/usr", "ext4", "/dev/nvme0n1p9", "rw");
    assert!(m.snap_err().contains("/usr"));

    let mut m = laptop();
    m.mount((0, 70), "/opt", "fuse.weird", "weird", "rw");
    assert!(m.snap_err().contains("/opt"));

    let mut m = laptop();
    m.mount((0, 71), "/srv", "exotic", "something", "rw");
    assert!(m.snap_err().contains("/srv"));
}

#[test]
fn root_on_unknown_or_unreachable_file_systems_fails_closed() {
    let mut m = laptop();
    m.cap.mountinfo = m.cap.mountinfo.replacen("259:2 / / rw,relatime shared:20 - ext4 /dev/nvme0n1p2", "0:40 / / rw,relatime shared:20 - fuse.rootfs rootfs", 1);
    m.path("/", (0, 40), "dir", 0);
    assert!(m.snap_err().contains("FUSE"), "{}", m.snap_err());

    let mut m = laptop();
    m.path("/", (0, 99), "dir", 0);
    assert!(m.snap_err().contains("not on any mounted file system"));
}

#[test]
fn container_root_overlay_with_invisible_layers_fails_closed() {
    let mut m = laptop();
    m.cap.mountinfo = m.cap.mountinfo.replacen(
        "259:2 / / rw,relatime shared:20 - ext4 /dev/nvme0n1p2 rw,errors=remount-ro",
        "0:48 / / rw,relatime shared:20 - overlay overlay rw,lowerdir=/var/lib/docker/overlay2/l/AAA:/var/lib/docker/overlay2/l/BBB,upperdir=/var/lib/docker/overlay2/x/diff,workdir=/var/lib/docker/overlay2/x/work,nouserxattr",
        1,
    );
    m.path("/", (0, 48), "dir", 0);
    m.path("/home/me", (0, 48), "dir", 0);
    m.path("/proc/self/exe", (0, 48), "file", 0);
    for p in ["/var/lib/docker/overlay2/l/AAA", "/var/lib/docker/overlay2/l/BBB", "/var/lib/docker/overlay2/x/diff", "/var/lib/docker/overlay2/x/work"] {
        m.cap.paths.insert(p.into(), PathFact::Missing);
    }
    let e = m.snap_err();
    assert!(e.contains("overlay layer"), "{e}");
}

#[test]
fn live_usb_session_protects_its_boot_stick() {
    let mut m = Machine::new(999);
    m.disk("nvme0n1", (259, 0), 512_110_190_592, false, false, Some("nvme"), NVME_PATH, "", "Samsung SSD");
    m.part("nvme0n1", "nvme0n1p1", (259, 1), 500_000_000_000, Some("ext4"), None);
    m.disk("sdb", (8, 16), 16_008_609_792, true, true, Some("usb"), USB_PATH, "Kingston", "DataTraveler");
    m.part("sdb", "sdb1", (8, 17), 6_000_000_000, Some("iso9660"), None);
    m.disk("sdc", (8, 32), 32_010_928_128, true, true, Some("usb"), USB_HDD_PATH, "SanDisk", "Ultra");
    m.disk("loop0", (7, 0), 2_900_000_768, false, false, None, "/sys/devices/virtual/block/loop0", "", "");
    m.sys("loop0").backing_file = Some("/mnt/medium/live/filesystem.squashfs".into());
    m.sys("loop0").ro = Some("1".into());
    m.mount((0, 30), "/", "overlay", "overlay", "rw,lowerdir=/run/live/rootfs/filesystem.squashfs/,upperdir=/run/live/overlay/rw,workdir=/run/live/overlay/work");
    m.mount((8, 17), "/mnt/medium", "iso9660", "/dev/sdb1", "ro");
    m.mount((7, 0), "/run/live/rootfs/filesystem.squashfs", "squashfs", "/dev/loop0", "ro");
    m.mount((0, 31), "/run/live/overlay", "tmpfs", "tmpfs", "rw");
    m.mount((0, 22), "/proc", "proc", "proc", "rw");
    m.path("/", (0, 30), "dir", 0);
    m.path("/proc/self/exe", (0, 30), "file", 0);
    m.path("/run/live/rootfs/filesystem.squashfs/", (7, 0), "dir", 0);
    m.path("/run/live/overlay/rw", (0, 31), "dir", 0);
    m.path("/run/live/overlay/work", (0, 31), "dir", 0);
    m.path("/mnt/medium/live/filesystem.squashfs", (8, 17), "file", 0);
    m.anchor("the running system (/)", "/", false, false);
    m.anchor("this program", "/proc/self/exe", false, false);
    let snap = m.snap();
    refused_because(&snap, "sdb", DEBUG, "it holds the running system (/)");
    assert!(linux::evaluate("sdc", &snap, Policy::default()).is_allowed());
    assert!(!linux::evaluate("nvme0n1", &snap, DEBUG).is_allowed());
    refused_because(&snap, "loop0", DEBUG, "running system");

    let mut lost = m.clone();
    lost.cap.paths.insert("/mnt/medium/live/filesystem.squashfs".into(), PathFact::Missing);
    assert!(lost.snap_err().contains("filesystem.squashfs"));

    let mut medium = m.clone();
    medium.cap.mountinfo = medium.cap.mountinfo.replace(" /mnt/medium ", " /run/live/medium ");
    medium.path("/run/live/medium/live/filesystem.squashfs", (8, 17), "file", 0);
    medium.sys("loop0").backing_file = Some("/run/live/medium/live/filesystem.squashfs".into());
    refused_because(&medium.snap(), "sdb", DEBUG, "it holds");
}

#[test]
fn lvm_on_luks_spanning_a_usb_disk_protects_that_disk() {
    let mut m = laptop();
    m.disk("sdc", (8, 32), 1_000_204_886_016, false, true, Some("usb"), USB_HDD_PATH, "WD", "Elements");
    m.part("sdc", "sdc1", (8, 33), 1_000_203_837_440, Some("LVM2_member"), None);
    m.virtual_dev("dm-0", (253, 0), "crypt", &["nvme0n1p2"], Some("LVM2_member"));
    m.virtual_dev("dm-1", (253, 1), "lvm", &["dm-0", "sdc1"], Some("ext4"));
    m.cap.mountinfo = m.cap.mountinfo.replacen("259:2 / / rw,relatime shared:20 - ext4 /dev/nvme0n1p2", "253:1 / / rw,relatime shared:20 - ext4 /dev/mapper/vg-root", 1);
    m.path("/", (253, 1), "dir", 0);
    m.path("/home/me", (253, 1), "dir", 1000);
    m.path("/proc/self/exe", (253, 1), "file", 0);
    let snap = m.snap();
    refused_because(&snap, "sdc", DEBUG, "it holds the running system (/)");
    refused_because(&snap, "sdc", DEBUG, "in use by dm-1");
    refused_because(&snap, "nvme0n1", DEBUG, "it holds the running system (/)");
    refused_because(&snap, "dm-1", DEBUG, "device-mapper");
    assert!(linux::evaluate("sdb", &snap, Policy::default()).is_allowed());

    let mut m = laptop();
    m.disk("sdd", (8, 48), 64_023_257_088, true, true, Some("usb"), USB_HDD_PATH, "Samsung", "BAR Plus");
    m.part("sdd", "sdd1", (8, 49), 64_022_208_512, Some("crypto_LUKS"), None);
    m.virtual_dev("dm-5", (253, 5), "crypt", &["sdd1"], Some("ext4"));
    m.mount((253, 5), "/media/me/secret", "ext4", "/dev/mapper/luks-1", "rw");
    let snap = m.snap();
    refused_because(&snap, "sdd", DEBUG, "in use by dm-5");
    assert!(!snap.protected.contains_key("sdd"));
}

#[test]
fn md_raid_and_btrfs_members_are_protected_together() {
    let mut m = laptop();
    m.disk("sdc", (8, 32), 1_000_204_886_016, false, true, Some("usb"), USB_HDD_PATH, "WD", "Elements");
    m.part("sdc", "sdc1", (8, 33), 1_000_203_837_440, Some("linux_raid_member"), None);
    m.part("sdb", "sdb2", (8, 18), 1_000_000, Some("linux_raid_member"), None);
    m.virtual_dev("md0", (9, 0), "raid1", &["sdc1", "sdb2"], Some("ext4"));
    m.mount((9, 0), "/home", "ext4", "/dev/md0", "rw");
    let snap = m.snap();
    refused_because(&snap, "sdc", DEBUG, "it holds the system mount /home");
    refused_because(&snap, "sdb", DEBUG, "it holds the system mount /home");
    refused_because(&snap, "md0", DEBUG, "software RAID");

    let mut m = laptop();
    m.disk("sdc", (8, 32), 1_000_204_886_016, false, true, Some("usb"), USB_HDD_PATH, "WD", "Elements");
    m.part("sdc", "sdc1", (8, 33), 1_000_203_837_440, Some("btrfs"), Some("btrfs-uuid"));
    m.lsblk_entry("nvme0n1p2").insert("fstype".into(), json!("btrfs"));
    m.lsblk_entry("nvme0n1p2").insert("uuid".into(), json!("btrfs-uuid"));
    m.cap.mountinfo = m.cap.mountinfo.replacen("259:2 / / rw,relatime shared:20 - ext4 /dev/nvme0n1p2", "0:33 / / rw,relatime shared:20 - btrfs /dev/nvme0n1p2", 1);
    m.node("/dev/nvme0n1p2", (259, 2));
    m.path("/", (0, 33), "dir", 0);
    m.path("/home/me", (0, 34), "dir", 1000);
    m.cap.paths.insert(
        "/home/me".into(),
        PathFact::Found(PathStat { dev: (0, 34), rdev: (0, 0), ino: 1, uid: 1000, kind: "dir".into(), real: Some("/home/me".into()) }),
    );
    m.path("/proc/self/exe", (0, 33), "file", 0);
    let snap = m.snap();
    refused_because(&snap, "sdc", DEBUG, "it holds the running system (/)");
    assert!(linux::evaluate("sdb", &snap, Policy::default()).is_allowed());
}

#[test]
fn zfs_root_pool_members_are_protected() {
    let mut m = laptop();
    m.disk("sdc", (8, 32), 1_000_204_886_016, false, true, Some("usb"), USB_HDD_PATH, "WD", "Elements");
    m.part("sdc", "sdc1", (8, 33), 1_000_203_837_440, Some("zfs_member"), None);
    m.lsblk_entry("sdc1").insert("label".into(), json!("rpool"));
    m.lsblk_entry("nvme0n1p2").insert("fstype".into(), json!("zfs_member"));
    m.lsblk_entry("nvme0n1p2").insert("label".into(), json!("rpool"));
    m.cap.mountinfo = m.cap.mountinfo.replacen("259:2 / / rw,relatime shared:20 - ext4 /dev/nvme0n1p2", "0:40 / / rw,relatime shared:20 - zfs rpool/ROOT/ubuntu_x", 1);
    m.path("/", (0, 40), "dir", 0);
    m.path("/home/me", (0, 40), "dir", 1000);
    m.path("/proc/self/exe", (0, 40), "file", 0);
    let snap = m.snap();
    refused_because(&snap, "sdc", DEBUG, "it holds the running system (/)");
    refused_because(&snap, "nvme0n1", DEBUG, "it holds the running system (/)");
    assert!(linux::evaluate("sdb", &snap, Policy::default()).is_allowed());

    m.lsblk_entry("sdc1").insert("label".into(), json!("tank"));
    m.lsblk_entry("nvme0n1p2").insert("label".into(), json!("tank"));
    assert!(m.snap_err().contains("ZFS"));
}

#[test]
fn appimage_mount_is_traced_through_the_appimage_file() {
    let mut m = laptop();
    m.mount((0, 70), "/tmp/.mount_IngotAbCd", "fuse.Ingot-x86_64.AppImage", "Ingot-x86_64.AppImage", "ro,nosuid,nodev");
    m.path("/proc/self/exe", (0, 70), "file", 1000);
    assert!(m.snap_err().contains("FUSE"));
    m.cap.anchors.retain(|a| a.path != "/proc/self/exe");
    m.anchor("this program", "/proc/self/exe", false, true);
    m.anchor("this program (AppImage)", "/media/me/STICK/Ingot-x86_64.AppImage", false, false);
    m.path("/media/me/STICK/Ingot-x86_64.AppImage", (8, 17), "file", 1000);
    refused_because(&m.snap(), "sdb", DEBUG, "it holds this program (AppImage)");
    m.path("/media/me/STICK/Ingot-x86_64.AppImage", (259, 2), "file", 1000);
    assert!(linux::evaluate("sdb", &m.snap(), Policy::default()).is_allowed());
}

#[test]
fn sd_cards_are_allowed_but_emmc_is_refused() {
    let mut m = laptop();
    m.disk("mmcblk0", (179, 0), 63_864_569_856, false, true, None, SD_PATH, "", "");
    m.sys("mmcblk0").mmc_type = Some("SD".into());
    m.sys("mmcblk0").mmc_name = Some("SD64G".into());
    m.disk("mmcblk1", (179, 32), 31_268_536_320, false, true, None, EMMC_PATH, "", "");
    m.sys("mmcblk1").mmc_type = Some("MMC".into());
    m.disk("mmcblk1boot0", (179, 64), 4_194_304, false, true, None, EMMC_PATH, "", "");
    m.sys("mmcblk1boot0").mmc_type = Some("MMC".into());
    let snap = m.snap();
    let d = allowed(&snap, "mmcblk0", Policy::default());
    assert_eq!(d.kind, DriveKind::Removable);
    assert_eq!(d.bus, "SD card");
    assert_eq!(d.name, "SD card SD64G");
    refused_because(&snap, "mmcblk1", DEBUG, "eMMC");
    refused_because(&snap, "mmcblk1boot0", DEBUG, "eMMC boot");
    let mut unknown = m.clone();
    unknown.sys("mmcblk0").mmc_type = None;
    refused_because(&unknown.snap(), "mmcblk0", DEBUG, "SD card");
    let mut locked = m.clone();
    locked.sys("mmcblk0").ro = Some("1".into());
    refused_because(&locked.snap(), "mmcblk0", DEBUG, "lock switch");
}

#[test]
fn virtual_and_special_devices_are_refused_by_name() {
    let mut m = laptop();
    for (name, dev, kind, what) in [
        ("zram0", (252, 0), "disk", "compressed RAM"),
        ("ram0", (1, 0), "disk", "RAM block"),
        ("nbd0", (43, 0), "disk", "network block"),
        ("md127", (9, 127), "raid1", "software RAID"),
        ("dm-4", (253, 4), "crypt", "device-mapper"),
        ("zd16", (230, 16), "disk", "ZFS volume"),
        ("vda", (254, 0), "disk", "virtual machine disk"),
        ("sr0", (11, 0), "rom", "optical"),
        ("fd0", (2, 0), "disk", "floppy"),
    ] {
        m.disk(name, dev, 1_073_741_824, true, true, Some("usb"), USB_PATH, "Fake", "Device");
        m.lsblk_entry(name).insert("type".into(), json!(kind));
        let snap = m.snap();
        refused_because(&snap, name, DEBUG, what);
        assert!(!linux::list_from(&snap, DEBUG).iter().any(|d| d.id == name), "{name} listed");
    }
}

#[test]
fn large_drives_are_flagged() {
    let mut m = laptop();
    m.disk("sdc", (8, 32), 2_000_398_934_016, false, true, Some("usb"), USB_HDD_PATH, "WD", "My Passport");
    let d = allowed(&m.snap(), "sdc", Policy::default());
    assert!(d.large);
    assert_eq!(d.kind, DriveKind::External);
}

fn with_loop(owner: u32) -> Machine {
    let mut m = laptop();
    m.disk("loop0", (7, 0), 268_435_456, false, false, None, "/sys/devices/virtual/block/loop0", "", "");
    m.sys("loop0").backing_file = Some("/work/flasher/test-out/loop.img".into());
    m.path("/work/flasher/test-out/loop.img", (259, 2), "file", owner);
    m
}

#[test]
fn loop_devices_are_test_disks_only_in_debug_mode() {
    let snap = with_loop(1000).snap();
    refused_because(&snap, "loop0", Policy::default(), "debug mode");
    let d = allowed(&snap, "/dev/loop0", DEBUG);
    assert_eq!(d.kind, DriveKind::DiskImage);
    assert_eq!(d.bus, "Loop device");
    assert_eq!(d.name, "Disk image loop.img");
    assert_eq!(d.size, 268_435_456);
    let ids: Vec<String> = linux::list_from(&snap, DEBUG).into_iter().map(|d| d.id).collect();
    assert_eq!(ids, vec!["sdb".to_string(), "loop0".to_string()]);
    let ids: Vec<String> = linux::list_from(&snap, Policy::default()).into_iter().map(|d| d.id).collect();
    assert_eq!(ids, vec!["sdb".to_string()]);

    refused_because(&with_loop(0).snap(), "loop0", DEBUG, "belongs to user 0");

    let mut m = with_loop(1000);
    m.sys("loop0").backing_file = Some("/work/flasher/test-out/loop.img (deleted)".into());
    refused_because(&m.snap(), "loop0", DEBUG, "deleted");

    let mut m = with_loop(1000);
    m.path("/work/flasher/test-out/loop.img", (259, 2), "block", 1000);
    refused_because(&m.snap(), "loop0", DEBUG, "not a regular file");

    let mut m = with_loop(1000);
    m.cap.paths.remove("/work/flasher/test-out/loop.img");
    refused_because(&m.snap(), "loop0", DEBUG, "cannot be inspected");

    let mut m = with_loop(1000);
    m.sys("loop0").backing_file = None;
    refused_because(&m.snap(), "loop0", DEBUG, "no backing file");

    let mut m = with_loop(1000);
    m.sys("loop0").ro = Some("1".into());
    refused_because(&m.snap(), "loop0", DEBUG, "read-only");

    let mut m = with_loop(1000);
    m.part("loop0", "loop0p1", (259, 8), 200_000_000, Some("ext4"), None);
    m.mount((259, 8), "/mnt/test", "ext4", "/dev/loop0p1", "rw");
    refused_because(&m.snap(), "loop0", DEBUG, "mounted file systems");
    refused_because(&m.snap(), "loop0p1", DEBUG, "partition");

    let mut m = with_loop(1000);
    m.lsblk_entry("loop0").insert("type".into(), json!("disk"));
    refused_because(&m.snap(), "loop0", DEBUG, "loop device");
}

#[test]
fn snap_loop_devices_are_refused_even_for_root() {
    let mut m = laptop();
    m.cap.uid = 0;
    m.disk("loop3", (7, 3), 58_000_000, false, false, None, "/sys/devices/virtual/block/loop3", "", "");
    m.sys("loop3").backing_file = Some("/var/lib/snapd/snaps/core22_1380.snap".into());
    m.sys("loop3").ro = Some("1".into());
    m.lsblk_entry("loop3").insert("ro".into(), json!(true));
    m.path("/var/lib/snapd/snaps/core22_1380.snap", (259, 2), "file", 0);
    m.mount((7, 3), "/snap/core22/1380", "squashfs", "/dev/loop3", "ro,nodev");
    let snap = m.snap();
    refused_because(&snap, "loop3", DEBUG, "read-only");
    refused_because(&snap, "loop3", DEBUG, "mounted file systems");
}

#[test]
fn capture_survives_a_json_round_trip() {
    let mut m = with_loop(1000);
    m.cap.paths.insert("/missing".into(), PathFact::Missing);
    m.cap.paths.insert("/denied".into(), PathFact::Failed("Permission denied".into()));
    let cap = m.capture();
    let back = Capture::from_json(&cap.to_json()).unwrap();
    assert_eq!(back.sys, cap.sys);
    assert_eq!(back.paths, cap.paths);
    assert_eq!(back.anchors, cap.anchors);
    assert_eq!(back.mountinfo, cap.mountinfo);
    assert_eq!(back.swaps, cap.swaps);
    assert_eq!(back.uid, cap.uid);
    let a: Value = serde_json::from_str(&back.lsblk).unwrap();
    let b: Value = serde_json::from_str(&cap.lsblk).unwrap();
    assert_eq!(a, b);
    assert!(Capture::from_json("{}").is_err());
    assert!(Capture::from_json("[1,2]").is_err());
}

fn fixture(name: &str) -> Capture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    Capture::from_json(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn name_forms(cap: &Capture) -> Vec<String> {
    let mut out = Vec::new();
    for name in cap.sys.keys() {
        out.push(name.clone());
        out.push(format!("/dev/{name}"));
    }
    out
}

#[test]
fn docker_container_fails_closed_as_captured() {
    let cap = fixture("linux-container.json");
    let e = linux::build_snapshot(&cap).unwrap_err();
    assert!(e.contains("overlay") || e.contains("swap"), "{e}");
}

#[test]
fn docker_host_devices_are_all_refused_when_the_root_is_resolved() {
    let cap = fixture("linux-container.json");
    host_devices_refused(cap.clone());
    let mut full = cap;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux-container-lsblk-O.json");
    full.lsblk = std::fs::read_to_string(path).unwrap();
    host_devices_refused(full);
}

#[test]
fn real_ubuntu_vm_with_usb_sd_and_loop_devices_gets_the_expected_verdicts() {
    let snap = linux::build_snapshot(&fixture("linux-qemu-ubuntu2404.json")).unwrap();
    let usb = allowed(&snap, "sdb", Policy::default());
    assert_eq!((usb.kind, usb.bus.as_str(), usb.volumes.clone()), (DriveKind::Removable, "USB", vec!["/mnt/stick".to_string()]));
    let sd = allowed(&snap, "/dev/mmcblk0", Policy::default());
    assert_eq!((sd.kind, sd.bus.as_str()), (DriveKind::Removable, "SD card"));
    assert_eq!(allowed(&snap, "loop0", DEBUG).kind, DriveKind::DiskImage);
    for (dev, policy, why) in [
        ("vda", DEBUG, "running system"),
        ("vda1", DEBUG, "partition"),
        ("vdb", DEBUG, "virtual machine disk"),
        ("sda", DEBUG, "internal disks are never used"),
        ("nvme0n1", DEBUG, "internal disks are never used"),
        ("sdc", DEBUG, "swap"),
        ("sr0", DEBUG, "optical"),
        ("sr1", DEBUG, "this program"),
        ("fd0", DEBUG, "floppy"),
        ("sdb1", DEBUG, "partition"),
        ("mmcblk0p1", DEBUG, "partition"),
        ("loop0", Policy::default(), "debug mode"),
        ("loop1", DEBUG, "belongs to user 0"),
        ("loop2", DEBUG, "deleted"),
        ("loop3", DEBUG, "mounted"),
        ("loop4", DEBUG, "lsblk does not list"),
        ("sdd", DEBUG, "kernel does not know"),
    ] {
        refused_because(&snap, dev, policy, why);
    }
    let ids = |p| linux::list_from(&snap, p).into_iter().map(|d| d.id).collect::<Vec<_>>();
    assert_eq!(ids(Policy::default()), ["mmcblk0", "sdb"]);
    assert_eq!(ids(DEBUG), ["mmcblk0", "sdb", "loop0"]);
}

fn host_devices_refused(mut cap: Capture) {
    assert!(cap.sys.contains_key("nvme0n1"));
    let root_line = cap.mountinfo.lines().find(|l| l.split(' ').nth(4) == Some("/")).unwrap().to_string();
    let mut fields: Vec<&str> = root_line.split(' ').collect();
    let sep = fields.iter().position(|f| *f == "-").unwrap();
    fields[2] = "259:3";
    fields[sep + 1] = "xfs";
    fields[sep + 2] = "/dev/nvme0n1p3";
    fields.truncate(sep + 3);
    fields.push("rw");
    cap.mountinfo = cap.mountinfo.replace(&root_line, &fields.join(" "));
    for (path, fact) in cap.paths.iter_mut() {
        let on_root = !path.starts_with("/var/lib/docker/") && !path.starts_with("/dev/") && path != "/swap.img";
        if on_root
            && let PathFact::Found(st) = fact
            && st.dev.0 == 0
        {
            st.dev = (259, 3);
        }
    }
    cap.paths.insert(
        "/swap.img".into(),
        PathFact::Found(PathStat { dev: (259, 3), rdev: (0, 0), ino: 12, uid: 0, kind: "file".into(), real: Some("/swap.img".into()) }),
    );
    let snap = linux::build_snapshot(&cap).unwrap();
    assert!(snap.protected.contains_key("nvme0n1"), "{:?}", snap.protected);
    for form in name_forms(&cap) {
        for policy in [Policy::default(), DEBUG] {
            assert!(!linux::evaluate(&form, &snap, policy).is_allowed(), "{form} allowed");
        }
    }
    refused_because(&snap, "nvme0n1", DEBUG, "not a removable, USB or SD card drive");
    refused_because(&snap, "/dev/nvme0n1p3", DEBUG, "partition");
    for policy in [Policy::default(), DEBUG] {
        assert!(linux::list_from(&snap, policy).is_empty());
    }
}

#[test]
fn this_machine_refuses_its_internal_and_virtual_devices() {
    let names: Vec<String> = std::fs::read_dir("/sys/class/block")
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let internal = |n: &str| {
        let dir = Path::new("/sys/class/block").join(n);
        let real = std::fs::canonicalize(&dir).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let removable = std::fs::read_to_string(dir.join("removable")).map(|s| s.trim() == "1").unwrap_or(false);
        dir.join("partition").exists()
            || n.starts_with("loop")
            || n.starts_with("dm-")
            || n.starts_with("md")
            || n.starts_with("zram")
            || (!removable && !real.contains("/usb") && !real.contains("mmc_host") && !real.contains("thunderbolt"))
    };
    let mut checked = 0;
    for n in names.iter().filter(|n| internal(n)) {
        for form in [n.clone(), format!("/dev/{n}")] {
            for policy in [Policy::default(), DEBUG] {
                if n.starts_with("loop") && policy.allow_ram_disks {
                    continue;
                }
                let v = guard::check(&form, policy);
                assert!(!v.is_allowed(), "{form} must be refused: {v:?}");
                assert!(guard::approve(&form, policy).is_err());
                checked += 1;
            }
        }
    }
    eprintln!("checked {checked} name forms of {} block devices", names.len());
    match guard::list(Policy::default()) {
        Ok(list) => {
            for d in list {
                assert!(!internal(&d.id), "{} listed", d.id);
            }
        }
        Err(e) => eprintln!("listing failed closed: {e}"),
    }
}

#[test]
fn file_destination_refuses_device_paths() {
    for p in ["/dev/sda", "/dev/nvme0n1", "/dev/loop0", "/dev/null", "/dev"] {
        assert!(ingot_core::Destination::file(p).is_err(), "{p}");
    }
}

#[test]
#[ignore]
fn write_live_capture() {
    let cap = linux::capture_live().unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-out");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("linux-capture.json"), cap.to_json()).unwrap();
    match linux::build_snapshot(&cap) {
        Ok(s) => eprintln!("snapshot ok; protected {:?}; candidates {:?}", s.protected, s.candidates),
        Err(e) => eprintln!("snapshot failed closed: {e}"),
    }
}
