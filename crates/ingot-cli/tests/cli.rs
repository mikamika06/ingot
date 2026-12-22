use std::path::PathBuf;
use std::process::Command;

fn out_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-out").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bytes(len: usize) -> Vec<u8> {
    let mut x: u32 = 2463534242;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

#[test]
fn plain_image_flashes_to_a_file_and_reads_back_equal() {
    let dir = out_dir(&format!("cli-{}", std::process::id()));
    let img = dir.join("disk.img");
    let data = bytes(3 << 20);
    std::fs::write(&img, &data).unwrap();
    let out = dir.join("written.img");
    let run = Command::new(env!("CARGO_BIN_EXE_ingot"))
        .args(["flash", img.to_str().unwrap(), "--to-file", out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert!(String::from_utf8_lossy(&run.stdout).contains("every byte matches"));
    assert_eq!(std::fs::read(&out).unwrap(), data);

    let info = Command::new(env!("CARGO_BIN_EXE_ingot")).args(["info", img.to_str().unwrap()]).output().unwrap();
    assert!(info.status.success());
    assert!(!String::from_utf8_lossy(&info.stdout).contains("mode:"));

    let opts = Command::new(env!("CARGO_BIN_EXE_ingot"))
        .args(["flash", img.to_str().unwrap(), "--to-file", out.to_str().unwrap(), "--win-bypass-checks"])
        .output()
        .unwrap();
    assert!(!opts.status.success());
    assert!(String::from_utf8_lossy(&opts.stderr).contains("need a Windows"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bad_account_names_are_refused_before_anything_runs() {
    let run = Command::new(env!("CARGO_BIN_EXE_ingot"))
        .args(["flash", "nothing.iso", "--to-file", "x.img", "--win-local-account", "a/b"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(2));
}
