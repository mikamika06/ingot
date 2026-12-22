use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const KEEP: usize = 5000;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ECHO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_echo(on: bool) {
    ECHO.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60)
}

pub fn line(text: impl AsRef<str>) {
    let entry = format!("{} {}", stamp(), text.as_ref());
    if ECHO.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{entry}");
    }
    let mut v = LINES.lock().unwrap_or_else(|e| e.into_inner());
    if v.len() >= KEEP {
        v.drain(..KEEP / 5);
    }
    v.push(entry);
}

pub fn len() -> usize {
    LINES.lock().unwrap_or_else(|e| e.into_inner()).len()
}

pub fn since(from: usize) -> Vec<String> {
    let v = LINES.lock().unwrap_or_else(|e| e.into_inner());
    v.get(from.min(v.len())..).map(|s| s.to_vec()).unwrap_or_default()
}

pub fn all() -> Vec<String> {
    since(0)
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::line(format!($($arg)*)) };
}
