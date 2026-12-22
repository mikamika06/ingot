use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use ingot_core::unattend::{self, WindowsSetupOptions};
use ingot_core::{
    AuthMode, Destination, Error, FlashOptions, Phase, Policy, Progress, Verdict, guard, human_bytes, human_rate, image,
    iso, windows,
};

static CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_: libc::c_int) {
    CANCEL.store(true, Ordering::SeqCst);
}

#[cfg(target_os = "macos")]
const TEST_DISKS: &str = "RAM disks you created";
#[cfg(not(target_os = "macos"))]
const TEST_DISKS: &str = "loop devices whose backing file you own";

#[cfg(target_os = "macos")]
const USAGE: &str = "ingot 0.1.0 - flash OS images to USB sticks and SD cards

usage:
  ingot list [--debug]
  ingot check <disk> [--debug]
  ingot info <image>
  ingot flash <image> <disk> [--yes] [--no-verify] [--no-eject] [--allow-large] [--debug] [--raw]
  ingot flash <image> --to-file <path> [--size <bytes|16G>] [--no-verify]

<disk> is a whole disk such as disk4 or /dev/disk4, as shown by `ingot list`.
Images: .img .iso .raw and the same compressed as .gz .xz .zst .bz2 .zip.
A Windows 10/11 .iso is written as a FAT32 UEFI drive (install.wim over 4 GB is split);
--raw writes it byte for byte instead. Other ISOs are always written byte for byte.

Windows setup options (written to autounattend.xml on the drive):
  --win-bypass-checks        remove the TPM 2.0, Secure Boot and 4 GB RAM requirements
  --win-no-online-account    remove the online Microsoft account requirement
  --win-local-account NAME   create a local administrator account NAME (implies the above)
  --win-regional             use this computer's keyboard, locale and time zone
  --win-no-privacy           turn off data collection and skip the privacy questions
  --win-no-bitlocker         turn off automatic BitLocker device encryption

--debug also lists RAM disks and -nomount disk images you attached with hdiutil (for testing).
Internal, system, APFS container and boot disks are always refused.";

#[cfg(not(target_os = "macos"))]
const USAGE: &str = "ingot 0.1.0 - flash OS images to USB sticks and SD cards

usage:
  ingot list [--debug]
  ingot check <disk> [--debug]
  ingot info <image>
  ingot flash <image> <disk> [--yes] [--no-verify] [--no-eject] [--allow-large] [--debug]
  ingot flash <image> --to-file <path> [--no-verify]

<disk> is a whole disk such as sdb, mmcblk0 or /dev/sdb, as shown by `ingot list`.
Writing to a drive needs root: run `sudo ingot flash ...`.
Images: .img .iso .raw and the same compressed as .gz .xz .zst .bz2 .zip.
--debug also lists loop devices whose backing file you own (for testing).
Internal, system, swap, LVM, RAID and boot disks are always refused.";

struct Args {
    positional: Vec<String>,
    yes: bool,
    no_verify: bool,
    no_eject: bool,
    allow_large: bool,
    debug: bool,
    to_file: Option<PathBuf>,
    chunk_mib: Option<usize>,
    auth: AuthMode,
    raw: bool,
    size: Option<u64>,
    win: WindowsSetupOptions,
    win_regional: bool,
}

fn parse_size(text: &str) -> Option<u64> {
    let t = text.trim();
    let (num, mult) = match t.char_indices().find(|(_, c)| c.is_ascii_alphabetic()) {
        Some((i, _)) => {
            let unit = t[i..].to_ascii_lowercase();
            let m: u64 = match unit.as_str() {
                "k" | "kib" => 1 << 10,
                "m" | "mib" => 1 << 20,
                "g" | "gib" => 1 << 30,
                "t" | "tib" => 1 << 40,
                "kb" => 1_000,
                "mb" => 1_000_000,
                "gb" => 1_000_000_000,
                "tb" => 1_000_000_000_000,
                _ => return None,
            };
            (&t[..i], m)
        }
        None => (t, 1),
    };
    num.trim().parse::<u64>().ok()?.checked_mul(mult)
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        positional: Vec::new(),
        yes: false,
        no_verify: false,
        no_eject: false,
        allow_large: false,
        debug: std::env::var_os("INGOT_DEBUG").is_some_and(|v| v == "1"),
        to_file: None,
        chunk_mib: None,
        auth: AuthMode::Auto,
        raw: false,
        size: None,
        win: WindowsSetupOptions::default(),
        win_regional: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--yes" | "-y" => a.yes = true,
            "--no-verify" => a.no_verify = true,
            "--no-eject" => a.no_eject = true,
            "--allow-large" => a.allow_large = true,
            "--debug" => a.debug = true,
            "--to-file" => a.to_file = Some(it.next().ok_or("--to-file needs a path")?.into()),
            "--raw" => a.raw = true,
            "--size" => {
                let v = it.next().ok_or("--size needs a size such as 16G")?;
                a.size = Some(parse_size(&v).ok_or("--size needs a size such as 16G or 16000000000")?);
            }
            "--win-bypass-checks" => a.win.bypass_hardware_checks = true,
            "--win-no-online-account" => a.win.allow_local_account = true,
            "--win-local-account" => {
                let name = it.next().ok_or("--win-local-account needs a name")?;
                unattend::validate_local_account_name(&name)?;
                a.win.allow_local_account = true;
                a.win.local_account = Some(name);
            }
            "--win-regional" => a.win_regional = true,
            "--win-no-privacy" => a.win.skip_privacy_questions = true,
            "--win-no-bitlocker" => a.win.disable_device_encryption = true,
            "--chunk-mib" => {
                let v = it.next().ok_or("--chunk-mib needs a number")?;
                a.chunk_mib = Some(v.parse().map_err(|_| "--chunk-mib needs a number")?);
            }
            "--auth" => {
                a.auth = match it.next().as_deref() {
                    Some("auto") => AuthMode::Auto,
                    Some("never") => AuthMode::Never,
                    Some("always") => AuthMode::Always,
                    _ => return Err("--auth takes auto, never or always".into()),
                }
            }
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ => a.positional.push(arg),
        }
    }
    Ok(a)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("ingot: {msg}\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let policy = Policy { allow_ram_disks: args.debug };
    let cmd = args.positional.first().map(String::as_str).unwrap_or("");
    let result = match (cmd, args.positional.len()) {
        ("list", 1) => cmd_list(policy),
        ("check", 2) => cmd_check(&args.positional[1], policy),
        ("info", 2) => cmd_info(&args.positional[1]),
        ("flash", 2) if args.to_file.is_some() => cmd_flash(&args, None, policy),
        ("flash", 3) if args.to_file.is_none() => cmd_flash(&args, Some(args.positional[2].clone()), policy),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("\ningot: {e}");
            match e {
                Error::Refused(_) => ExitCode::from(3),
                ref e if e.is_cancelled() => ExitCode::from(130),
                _ => ExitCode::from(1),
            }
        }
    }
}

fn cmd_list(policy: Policy) -> Result<(), Error> {
    let drives = guard::list(policy)?;
    if drives.is_empty() {
        println!("No removable or external drives found. Plug in a USB stick or SD card.");
        if policy.allow_ram_disks {
            println!("(debug: {TEST_DISKS} would be listed too)");
        }
        return Ok(());
    }
    for d in drives {
        let vols = if d.volumes.is_empty() { String::new() } else { format!("  volumes: {}", d.volumes.join(", ")) };
        let large = if d.large { "  [large drive]" } else { "" };
        println!("{:<8} {:>9}  {:<9} {:<10} {}{}{}", d.id, human_bytes(d.size), d.kind.label(), d.bus, d.name, large, vols);
    }
    Ok(())
}

fn cmd_check(device: &str, policy: Policy) -> Result<(), Error> {
    match guard::check(device, policy) {
        Verdict::Allowed(d) => {
            println!("allowed: {}", d.describe());
            if d.large {
                println!("note: larger than {}; flashing needs --allow-large", human_bytes(guard::LARGE_DRIVE_BYTES));
            }
            Ok(())
        }
        Verdict::Refused(r) => {
            println!("refused: {}", r.device);
            for reason in &r.reasons {
                println!("  - {reason}");
            }
            Err(Error::Refused(r))
        }
    }
}

fn cmd_info(path: &str) -> Result<(), Error> {
    let info = image::inspect(&PathBuf::from(path))?;
    println!("file:    {}", info.path.display());
    println!("format:  {}", info.format.label());
    if let Some(inner) = &info.inner_name {
        println!("inside:  {inner}");
    }
    println!("on disk: {} ({} bytes)", human_bytes(info.file_size), info.file_size);
    match info.image_size {
        Some(s) => println!("image:   {} ({} bytes)", human_bytes(s), s),
        None => println!("image:   size known after writing ({} does not record it reliably)", info.format.label()),
    }
    if info.format == image::Format::Raw {
        match iso::detect_mode(&info.path) {
            Ok((iso::IsoMode::Windows { .. }, _)) => {
                if let Some(win) = windows::inspect(&info.path)? {
                    println!("mode:    Windows {} installer, language {}", win.arch_label(), win.image_language());
                    println!("         written as a FAT32 UEFI drive; needs a drive of at least {}", human_bytes(win.min_drive_size()));
                    if win.needs_split() {
                        println!("         {} is {} and will be split into .swm parts", win.install_image, human_bytes(win.install_size));
                    }
                }
            }
            Ok((iso::IsoMode::Hybrid, _)) => println!("mode:    bootable hybrid ISO, written byte for byte"),
            Ok((iso::IsoMode::DataOnly, Some(_))) => {
                println!("mode:    ISO without a boot partition table; written byte for byte it may not boot from USB")
            }
            _ => {}
        }
    }
    Ok(())
}

fn confirm(drive: &ingot_core::Drive) -> Result<bool, Error> {
    eprintln!("\nThis will ERASE everything on {}.", drive.describe());
    if !drive.volumes.is_empty() {
        eprintln!("Volumes on it: {}", drive.volumes.join(", "));
    }
    eprint!("Type {} to continue: ", drive.id);
    io::stderr().flush().ok();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).map_err(|e| Error::System(format!("cannot read the answer: {e}")))?;
    Ok(line.trim() == drive.id)
}

fn cmd_flash(args: &Args, device: Option<String>, policy: Policy) -> Result<(), Error> {
    let image_path = PathBuf::from(&args.positional[1]);
    let info = image::inspect(&image_path)?;
    let size_text = info.image_size.map(human_bytes).unwrap_or_else(|| "unknown size".into());
    eprintln!("image: {} ({}, {})", info.display_name(), info.format.label(), size_text);
    let win = if !args.raw && info.format == image::Format::Raw { windows::inspect(&info.path)? } else { None };
    let mut setup = args.win.clone();
    if args.win_regional {
        setup.regional = Some(unattend::regional_from_this_user().ok_or_else(|| {
            Error::System("could not read this computer's regional settings".into())
        })?);
    }
    if win.is_none() && setup.any() {
        return Err(Error::System("Windows setup options need a Windows 10/11 ISO".into()));
    }
    if let Some(w) = &win {
        eprintln!(
            "mode:  Windows {} installer, written as a FAT32 UEFI drive{}",
            w.arch_label(),
            if w.needs_split() { "; install.wim will be split" } else { "" }
        );
        if let Some(r) = &setup.regional {
            eprintln!("regional settings: {} / {} / {} ({})", r.user_locale, r.input_locale, r.time_zone, r.source);
        }
    }

    let dest = match device {
        Some(dev) => {
            let approved = guard::approve(&dev, policy)?;
            let drive = approved.drive().clone();
            if drive.large && !args.allow_large {
                return Err(Error::System(format!(
                    "{} is larger than {}, which is unusual for a USB stick or SD card. Pass --allow-large if you are sure.",
                    drive.describe(),
                    human_bytes(guard::LARGE_DRIVE_BYTES)
                )));
            }
            if !args.yes && !confirm(&drive)? {
                return Err(Error::Cancelled);
            }
            Destination::device(approved)
        }
        None => Destination::file(args.to_file.clone().unwrap_or_default())?,
    };
    eprintln!("target: {}", dest.label());

    unsafe {
        libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t);
    }
    let opts = FlashOptions {
        verify: !args.no_verify,
        eject: !args.no_eject,
        chunk_size: args.chunk_mib.map(|m| m << 20).unwrap_or(ingot_core::flash::DEFAULT_CHUNK),
        auth: args.auth,
        file_size: if win.is_some() { args.size.or(Some(16 << 30)) } else { None },
    };
    let tty = io::stderr().is_terminal();
    let mut last_phase = Phase::Preparing;
    let mut last_pct: i64 = -1;
    let mut on_progress = |p: &Progress| {
        if p.phase != last_phase {
            if tty {
                eprintln!();
            }
            last_phase = p.phase;
            last_pct = -1;
            if !matches!(p.phase, Phase::Writing | Phase::Verifying | Phase::PreparingFiles) {
                eprint!("{}...", p.phase.label());
                if !tty {
                    eprintln!();
                }
                return;
            }
        }
        if !matches!(p.phase, Phase::Writing | Phase::Verifying | Phase::PreparingFiles) {
            return;
        }
        let pct = (p.fraction * 100.0).floor() as i64;
        let total = p.total.map(|t| format!(" / {}", human_bytes(t))).unwrap_or_default();
        let line = format!("{:<10} {:>5.1}%  {}{}  {}", p.phase.label(), p.fraction * 100.0, human_bytes(p.bytes), total, human_rate(p.rate));
        if tty {
            eprint!("\r{line:<72}");
        } else if pct / 10 != last_pct / 10 {
            eprintln!("{line}");
        }
        last_pct = pct;
    };
    let report = match &win {
        Some(w) => windows::flash_windows(w, &setup, &dest, &opts, &CANCEL, &mut on_progress)?,
        None => ingot_core::flash(&info, &dest, &opts, &CANCEL, &mut on_progress)?,
    };
    eprintln!();
    let wrate = report.image_bytes as f64 / report.write_secs.max(1e-9);
    println!(
        "wrote {} in {:.2} s ({})",
        human_bytes(report.image_bytes),
        report.write_secs,
        human_rate(wrate)
    );
    if let Some(v) = report.verify_secs {
        println!(
            "verified {} in {:.2} s ({}), every byte matches",
            human_bytes(report.image_bytes),
            v,
            human_rate(report.image_bytes as f64 / v.max(1e-9))
        );
    } else {
        println!("not verified (--no-verify)");
    }
    println!("digest xxh3-128 {:032x}", report.digest);
    if report.ejected {
        println!("ejected: safe to remove");
    }
    if let Some(note) = &report.eject_note {
        println!("{note}");
    }
    Ok(())
}
