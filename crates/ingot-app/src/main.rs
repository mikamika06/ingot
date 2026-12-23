#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Instant;

fn cli_args() -> Option<Vec<String>> {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    let called = std::path::Path::new(&argv0).file_name().and_then(|n| n.to_str()).unwrap_or("");
    if called == "ingot" {
        return Some(rest);
    }
    if rest.first().map(String::as_str) == Some("cli") {
        return Some(rest[1..].to_vec());
    }
    None
}

fn main() -> eframe::Result {
    if let Some(args) = cli_args() {
        std::process::exit(i32::from(ingot_cli::run_code(args)));
    }
    let t0 = Instant::now();
    let probe = std::env::var_os("INGOT_STARTUP_PROBE").map(|_| t0);
    let mut debug = std::env::var_os("INGOT_DEBUG").is_some_and(|v| v == "1");
    let mut initial: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        if arg == "--debug" {
            debug = true;
        } else if !arg.to_string_lossy().starts_with('-') {
            initial = Some(PathBuf::from(arg));
        }
    }
    ingot_app::run_gui(debug, initial, probe)
}
