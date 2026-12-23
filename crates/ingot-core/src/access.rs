#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteAccess {
    Root,
    SystemPrompt { how: String },
    Unavailable { why: String, fix: String },
}

pub fn write_access() -> WriteAccess {
    if cfg!(target_os = "macos") {
        return WriteAccess::SystemPrompt { how: "macOS asks for your password".into() };
    }
    if unsafe { libc::geteuid() } == 0 {
        return WriteAccess::Root;
    }
    #[cfg(target_os = "linux")]
    if has_udisks() {
        return WriteAccess::SystemPrompt { how: "Linux asks for your password".into() };
    }
    WriteAccess::Unavailable {
        why: "Writing to drives needs administrator rights.".into(),
        fix: "sudo -E ./ingot-linux-x86_64.AppImage".into(),
    }
}

#[cfg(target_os = "linux")]
fn has_udisks() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(crate::dbus::has_udisks)
}
