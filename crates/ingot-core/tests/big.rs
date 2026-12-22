#![cfg(target_os = "macos")]

mod common;

use std::time::Instant;

use common::*;

const GIB: u64 = 1 << 30;

fn free_bytes(path: &std::path::Path) -> u64 {
    let c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::statvfs(c.as_ptr(), &mut st) }, 0);
    st.f_bavail as u64 * st.f_frsize as u64
}

#[test]
#[ignore]
fn one_gib_image_every_format_file_and_ram_disk() {
    let dir = images_dir();
    let free = free_bytes(&dir);
    assert!(free > 10 * 1_000_000_000, "less than 10 GB free ({free}); refusing to create 2+ GB of test data");
    let raw = dir.join("big-1g.img");
    let t = Instant::now();
    make_image(&raw, GIB, 42);
    eprintln!("image ready in {:.1}s", t.elapsed().as_secs_f64());
    let want = sha256_file(&raw);
    let disk = RamDisk::new(GIB + (4 << 20));
    for kind in [Kind::Raw, Kind::Gz, Kind::XzMt, Kind::Zst, Kind::Bz2, Kind::ZipDeflate] {
        let t = Instant::now();
        let src = compressed(&raw, kind);
        let size = std::fs::metadata(&src).unwrap().len();
        eprintln!("{kind:?}: source {} bytes, prepared in {:.1}s", size, t.elapsed().as_secs_f64());

        let out = out_dir("big").join("out.img");
        let rep = flash_to_file(&src, &out);
        assert_eq!(rep.image_bytes, GIB);
        assert_eq!(sha256_file(&out), want, "{kind:?} file output differs");
        std::fs::remove_file(&out).unwrap();
        eprintln!(
            "{kind:?}: file   write {:.2}s verify {:.2}s",
            rep.write_secs,
            rep.verify_secs.unwrap()
        );

        let rep = flash_to_ram(&src, &disk);
        assert_eq!(rep.image_bytes, GIB);
        let (got, _) = disk.sha256_prefix(GIB);
        assert_eq!(got, want, "{kind:?} RAM disk content differs");
        eprintln!(
            "{kind:?}: ramdisk write {:.2}s ({:.0} MB/s) verify {:.2}s ({:.0} MB/s)",
            rep.write_secs,
            GIB as f64 / rep.write_secs / 1e6,
            rep.verify_secs.unwrap(),
            GIB as f64 / rep.verify_secs.unwrap() / 1e6
        );
    }
}
