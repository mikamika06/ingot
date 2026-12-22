mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use ingot_core::wim;

fn imagex() -> Option<PathBuf> {
    for p in ["/opt/homebrew/bin/wimlib-imagex", "/usr/local/bin/wimlib-imagex", "/usr/bin/wimlib-imagex"] {
        if Path::new(p).is_file() {
            return Some(PathBuf::from(p));
        }
    }
    None
}

fn fill(dir: &Path) {
    std::fs::create_dir_all(dir.join("sub/deeper")).unwrap();
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut files: Vec<(String, usize)> = (0..40).map(|i| (format!("sub/part{i:02}.bin"), 150_000 + i * 977)).collect();
    files.extend([("a.bin".to_string(), 700_000), ("sub/deeper/c.txt".to_string(), 12345), ("empty".to_string(), 0)]);
    for (name, size) in files {
        let mut v = Vec::with_capacity(size);
        while v.len() < size {
            v.extend_from_slice(&next().to_le_bytes());
        }
        v.truncate(size);
        std::fs::write(dir.join(&name), v).unwrap();
    }
}

#[test]
fn split_verify_and_detect_damage() {
    let Some(tool) = imagex() else {
        eprintln!("wimlib-imagex not installed; skipping");
        return;
    };
    if let Err(e) = wim::available() {
        eprintln!("libwim not available ({e}); skipping");
        return;
    }
    let root = common::out_dir(&format!("wim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let src = root.join("src");
    fill(&src);
    let source_wim = root.join("install.wim");
    let st = Command::new(&tool)
        .args(["capture", src.to_str().unwrap(), source_wim.to_str().unwrap(), "test", "--compress=none"])
        .output()
        .unwrap();
    assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));

    let parts_dir = root.join("parts");
    std::fs::create_dir_all(&parts_dir).unwrap();
    let first = parts_dir.join("install.swm");
    let cancel = AtomicBool::new(false);
    let mut seen = 0u64;
    let parts = wim::split(&source_wim, &first, 1 << 20, &mut |done, _| seen = seen.max(done), &cancel).unwrap();
    assert!(parts.len() >= 4, "{parts:?}");
    assert!(seen > 0);
    for p in &parts {
        assert!(std::fs::metadata(p).unwrap().len() <= (1 << 20) + (64 << 10), "{p:?} too big");
    }
    wim::verify_split(&first, &mut |_, _| {}, &cancel).unwrap();

    let applied = root.join("applied");
    let st = Command::new(&tool)
        .args(["apply", first.to_str().unwrap(), "1", applied.to_str().unwrap()])
        .arg(format!("--ref={}", parts_dir.join("install*.swm").display()))
        .output()
        .unwrap();
    assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
    for name in ["a.bin", "sub/part00.bin", "sub/part39.bin", "sub/deeper/c.txt", "empty"] {
        assert_eq!(std::fs::read(src.join(name)).unwrap(), std::fs::read(applied.join(name)).unwrap(), "{name}");
    }

    let victim = &parts[2];
    let mut bytes = std::fs::read(victim).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x40;
    std::fs::write(victim, bytes).unwrap();
    assert!(wim::verify_split(&first, &mut |_, _| {}, &cancel).is_err(), "damaged part must fail verification");
    std::fs::remove_dir_all(&root).unwrap();
}
