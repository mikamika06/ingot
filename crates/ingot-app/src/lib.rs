pub mod theme;
mod widgets;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, CornerRadius, FontId, Layout as ELayout, RichText, Stroke, Vec2, vec2};
use ingot_core::access::{self, WriteAccess};
use ingot_core::download::{self, Choice, DownloadProgress, Options};
use ingot_core::job::{self, Boot, Choices, FileSystem, Job, Layout, PartitionScheme, TargetSystem};
use ingot_core::unattend::{self, RegionalSettings, WindowsSetupOptions};
use ingot_core::{Destination, Drive, DriveKind, FlashOptions, Phase, Policy, Progress, Report, guard};

use theme::Palette;
use widgets::{ButtonKind, FIELD_H, Glyph};

#[cfg(target_os = "macos")]
const FILE_MANAGER: &str = "Finder";
#[cfg(not(target_os = "macos"))]
const FILE_MANAGER: &str = "your file manager";

const IMAGE_EXTENSIONS: [&str; 11] = ["img", "iso", "raw", "bin", "dd", "gz", "xz", "zst", "zstd", "bz2", "zip"];
const WIDTH: f32 = 560.0;
const GIB: u64 = 1 << 30;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct WatchState {
    drives: Vec<Drive>,
    error: Option<String>,
    loaded: bool,
}

struct Watch {
    state: Arc<Mutex<WatchState>>,
    paused: Arc<AtomicBool>,
}

fn drive_key(d: &Drive) -> (String, u64, String, Vec<String>) {
    (d.id.clone(), d.size, d.name.clone(), d.volumes.clone())
}

impl Watch {
    fn start(ctx: egui::Context, policy: Policy) -> Watch {
        let state = Arc::new(Mutex::new(WatchState::default()));
        let paused = Arc::new(AtomicBool::new(false));
        let (s, p) = (state.clone(), paused.clone());
        std::thread::Builder::new()
            .name("drive-watch".into())
            .spawn(move || {
                let mut last_error: Option<String> = None;
                loop {
                    if !p.load(Ordering::Relaxed) {
                        let result = guard::list(policy);
                        let mut st = lock(&s);
                        let changed = match &result {
                            Ok(list) => {
                                let old: Vec<_> = st.drives.iter().map(drive_key).collect();
                                let new: Vec<_> = list.iter().map(drive_key).collect();
                                old != new || !st.loaded || st.error.is_some()
                            }
                            Err(e) => st.error.as_deref() != Some(&e.to_string()) || !st.loaded,
                        };
                        match result {
                            Ok(list) => {
                                st.drives = list;
                                st.error = None;
                                last_error = None;
                            }
                            Err(e) => {
                                let text = e.to_string();
                                if last_error.as_deref() != Some(&text) {
                                    ingot_core::log!("Drive list refused: {text}");
                                    last_error = Some(text.clone());
                                }
                                st.drives.clear();
                                st.error = Some(text);
                            }
                        }
                        st.loaded = true;
                        drop(st);
                        if changed {
                            ctx.request_repaint();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1500));
                }
            })
            .expect("drive watcher thread");
        Watch { state, paused }
    }
}

enum Drives {
    Live(Watch),
    Fixed(Vec<Drive>),
}

#[derive(Default)]
struct JobState {
    progress: Option<Progress>,
    done: Option<Result<Report, (String, bool)>>,
}

struct Running {
    cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<JobState>>,
    image_name: String,
    drive: Drive,
    started: Instant,
    log_from: usize,
}

enum Outcome {
    Done { report: Report, image_name: String, drive: Drive, secs: f64 },
    Failed { message: String, cancelled: bool, secs: f64 },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modal {
    None,
    WindowsOptions,
    Confirm,
    Download,
    Log,
    About,
    Failure,
}

#[derive(Default, Clone)]
pub struct WinChoices {
    pub bypass: bool,
    pub no_online: bool,
    pub local: bool,
    pub account: String,
    pub regional: bool,
    pub privacy: bool,
    pub bitlocker: bool,
}

#[derive(Default)]
struct DlShared {
    options: Option<(Choice, Result<Options, String>)>,
    progress: Option<DownloadProgress>,
    done: Option<Result<PathBuf, String>>,
    busy_options: bool,
}

struct DownloadUi {
    choice: Choice,
    requested: Option<Choice>,
    shared: Arc<Mutex<DlShared>>,
    cancel: Arc<AtomicBool>,
    fetching: bool,
    dir: PathBuf,
}

impl DownloadUi {
    fn new() -> DownloadUi {
        DownloadUi {
            choice: Choice { product: "windows11".into(), ..Default::default() },
            requested: None,
            shared: Arc::new(Mutex::new(DlShared::default())),
            cancel: Arc::new(AtomicBool::new(false)),
            fetching: false,
            dir: download_dir(),
        }
    }
}

fn download_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let d = home.join("Downloads");
    if d.is_dir() { d } else { home }
}

pub struct Demo {
    pub drives: Vec<Drive>,
    pub target: Option<PathBuf>,
    pub image: Option<PathBuf>,
    pub access: Option<WriteAccess>,
}

#[derive(Default, Clone, Copy)]
struct Picked {
    scheme: bool,
    target: bool,
    fs: bool,
}

pub struct App {
    policy: Policy,
    palette: Palette,
    dark: bool,
    image_path: Option<PathBuf>,
    boot: Option<Boot>,
    boot_error: Option<String>,
    non_bootable: bool,
    layout: Layout,
    label_edited: bool,
    picked: Picked,
    persistence_gib: u32,
    check_blocks: bool,
    block_passes: u8,
    drive: Option<Drive>,
    user_chose_drive: bool,
    large_ack: bool,
    pub modal: Modal,
    drives: Drives,
    running: Option<Running>,
    outcome: Option<Outcome>,
    probe: Option<Instant>,
    frames: u64,
    pub win: WinChoices,
    regional: Option<Option<RegionalSettings>>,
    dl: DownloadUi,
    access: WriteAccess,
    demo_target: Option<PathBuf>,
    last_height: f32,
    status_note: Option<(String, bool)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, policy: Policy, probe: Option<Instant>, initial: Option<PathBuf>) -> App {
        let watch = Watch::start(cc.egui_ctx.clone(), policy);
        let mut app = App::build(cc, policy, probe, Drives::Live(watch), access::write_access());
        if let Some(path) = initial {
            app.set_image(path);
        }
        app
    }

    pub fn demo(cc: &eframe::CreationContext<'_>, demo: Demo) -> App {
        let access = demo.access.unwrap_or(WriteAccess::SystemPrompt { how: "demo".into() });
        let mut app = App::build(cc, Policy::default(), None, Drives::Fixed(demo.drives), access);
        app.demo_target = demo.target;
        if let Some(path) = demo.image {
            app.set_image(path);
        }
        app
    }

    fn build(cc: &eframe::CreationContext<'_>, policy: Policy, probe: Option<Instant>, drives: Drives, access: WriteAccess) -> App {
        theme::install_fonts(&cc.egui_ctx);
        let dark = cc.egui_ctx.global_style().visuals.dark_mode;
        theme::install_style(&cc.egui_ctx);
        match std::env::var("INGOT_THEME").as_deref() {
            Ok("dark") => cc.egui_ctx.set_theme(egui::ThemePreference::Dark),
            Ok("light") => cc.egui_ctx.set_theme(egui::ThemePreference::Light),
            _ => {}
        }
        App {
            policy,
            palette: Palette::for_mode(dark),
            dark,
            image_path: None,
            boot: None,
            boot_error: None,
            non_bootable: false,
            layout: Layout { label: String::new(), ..job::default_layout(&Boot::NonBootable, None) },
            label_edited: false,
            picked: Picked::default(),
            persistence_gib: 0,
            check_blocks: false,
            block_passes: 1,
            drive: None,
            user_chose_drive: false,
            large_ack: false,
            modal: Modal::None,
            drives,
            running: None,
            outcome: None,
            probe,
            frames: 0,
            win: WinChoices::default(),
            regional: None,
            dl: DownloadUi::new(),
            access,
            demo_target: None,
            last_height: 0.0,
            status_note: None,
        }
    }

    pub fn set_image(&mut self, path: PathBuf) {
        self.status_note = None;
        match Boot::inspect(&path) {
            Ok(boot) => {
                ingot_core::log!("Image: {} ({})", path.display(), boot_kind(&boot));
                self.boot = Some(boot);
                self.boot_error = None;
                self.non_bootable = false;
            }
            Err(e) => {
                ingot_core::log!("Image refused: {}: {e}", path.display());
                self.boot = None;
                self.boot_error = Some(e.to_string());
            }
        }
        self.image_path = Some(path);
        self.label_edited = false;
        self.persistence_gib = 0;
        self.outcome = None;
        self.refresh_layout();
    }

    pub fn set_non_bootable(&mut self, on: bool) {
        self.non_bootable = on;
        self.label_edited = false;
        self.outcome = None;
        self.refresh_layout();
    }

    pub fn select_drive(&mut self, id: &str) {
        let list = self.drive_list().0;
        if let Some(d) = list.into_iter().find(|d| d.id == id) {
            self.drive = Some(d);
            self.user_chose_drive = true;
            self.outcome = None;
            self.refresh_layout();
        }
    }

    pub fn set_layout(&mut self, scheme: PartitionScheme, target: TargetSystem) {
        self.layout.scheme = scheme;
        self.layout.target = target;
        self.picked.scheme = true;
        self.picked.target = true;
        self.refresh_layout();
    }

    pub fn set_persistence_gib(&mut self, gib: u32) {
        self.persistence_gib = gib;
    }

    fn effective_boot(&self) -> Option<Boot> {
        if self.non_bootable { Some(Boot::NonBootable) } else { self.boot.clone() }
    }

    fn choices(&self) -> Option<Choices> {
        self.effective_boot().map(|b| job::choices(&b, self.drive.as_ref().map(|d| d.size)))
    }

    fn refresh_layout(&mut self) {
        let Some(boot) = self.effective_boot() else { return };
        let size = self.drive.as_ref().map(|d| d.size);
        let c = job::choices(&boot, size);
        let def = job::default_layout(&boot, size);
        let keep_scheme = self.picked.scheme && c.schemes.contains(&self.layout.scheme) && !c.locked_by_image;
        let scheme = if keep_scheme { self.layout.scheme } else { def.scheme };
        let targets: Vec<TargetSystem> = c.targets.iter().find(|(s, _)| *s == scheme).map(|(_, t)| t.clone()).unwrap_or_default();
        let target = if self.picked.target && targets.contains(&self.layout.target) {
            self.layout.target
        } else {
            targets.first().copied().unwrap_or(def.target)
        };
        let fs = if self.picked.fs && c.file_systems.contains(&self.layout.fs) { self.layout.fs } else { def.fs };
        let mut layout = Layout { scheme, target, fs, cluster: None, label: def.label.clone() };
        let (clusters, _) = job::clusters_for(&boot, &layout, size);
        layout.cluster = self.layout.cluster.filter(|c| clusters.contains(c));
        if self.label_edited && c.label_max > 0 {
            layout.label = self.layout.label.chars().take(c.label_max).collect();
        }
        self.layout = layout;
        let max = self.persistence_max_gib();
        if self.persistence_gib > max {
            self.persistence_gib = max;
        }
    }

    fn persistence_max_gib(&self) -> u32 {
        self.choices().and_then(|c| c.persistence_max).map(|b| (b / GIB) as u32).unwrap_or(0)
    }

    fn drive_list(&self) -> (Vec<Drive>, bool, Option<String>) {
        match &self.drives {
            Drives::Fixed(list) => (list.clone(), true, None),
            Drives::Live(w) => {
                let st = lock(&w.state);
                (st.drives.clone(), st.loaded, st.error.clone())
            }
        }
    }

    fn sync_drives(&mut self) -> (Vec<Drive>, bool, Option<String>) {
        let (drives, loaded, error) = self.drive_list();
        if self.running.is_some() {
            return (drives, loaded, error);
        }
        let before = self.drive.as_ref().map(|d| (d.id.clone(), d.size));
        if let Some(sel) = &self.drive {
            match drives.iter().find(|d| d.id == sel.id && d.size == sel.size && d.name == sel.name).cloned() {
                Some(d) => self.drive = Some(d),
                None => {
                    self.drive = None;
                    self.user_chose_drive = false;
                    self.large_ack = false;
                }
            }
        }
        if self.drive.is_none() && !self.user_chose_drive {
            if let Some(d) = drives.iter().find(|d| !d.large && self.fits(d)) {
                self.drive = Some(d.clone());
            }
        }
        if before != self.drive.as_ref().map(|d| (d.id.clone(), d.size)) {
            self.refresh_layout();
        }
        (drives, loaded, error)
    }

    fn fits(&self, d: &Drive) -> bool {
        match self.effective_boot() {
            Some(Boot::Windows(w)) => d.size >= w.min_drive_size(),
            Some(Boot::Image { info, .. }) => match info.image_size {
                Some(size) => size.div_ceil(d.block_size) * d.block_size + self.persistence_gib as u64 * GIB <= d.size,
                None => true,
            },
            _ => true,
        }
    }

    fn label_error(&self) -> Option<String> {
        let c = self.choices()?;
        if c.label_max == 0 || !self.label_edited {
            return None;
        }
        let bad = self.layout.label.chars().find(|ch| !ch.is_ascii() || "\"*+,./:;<=>?[\\]|".contains(*ch) || ch.is_ascii_control());
        bad.map(|ch| format!("The volume label cannot contain “{ch}”."))
    }

    fn start_blocker(&self) -> Option<String> {
        if matches!(self.access, WriteAccess::Unavailable { .. }) {
            return Some("Writing to drives needs administrator rights here.".into());
        }
        if self.effective_boot().is_none() {
            return Some(if self.boot_error.is_some() { "This image cannot be used." } else { "Choose an image, or Non bootable." }.into());
        }
        let Some(d) = &self.drive else { return Some("Choose a drive.".into()) };
        if !self.fits(d) {
            return Some(if self.persistence_gib > 0 { "The image and the persistent partition do not fit on this drive." } else { "The image is larger than this drive." }.into());
        }
        self.label_error()
    }

    fn choose_image(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Choose an image to flash")
            .add_filter("Disk images", &IMAGE_EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_file();
        match picked {
            Some(path) => self.set_image(path),
            None if cfg!(target_os = "linux") && !file_dialog_available() => {
                self.status_note = Some((
                    "No file chooser is available on this desktop. Drop the image onto this window, or start Ingot with the image path as an argument.".into(),
                    true,
                ));
            }
            None => {}
        }
    }

    fn setup_options(&mut self) -> Result<WindowsSetupOptions, String> {
        let c = &self.win;
        let mut o = WindowsSetupOptions {
            bypass_hardware_checks: c.bypass,
            allow_local_account: c.no_online || c.local,
            skip_privacy_questions: c.privacy,
            disable_device_encryption: c.bitlocker,
            ..Default::default()
        };
        if c.local {
            let name = c.account.trim().to_string();
            unattend::validate_local_account_name(&name)?;
            o.local_account = Some(name);
        }
        if c.regional {
            match self.regional.get_or_insert_with(unattend::regional_from_this_user) {
                Some(r) => o.regional = Some(r.clone()),
                None => return Err("This computer's regional settings could not be read.".into()),
            }
        }
        Ok(o)
    }

    fn start_flash(&mut self, ctx: &egui::Context) {
        let (Some(boot), Some(drive)) = (self.effective_boot(), self.drive.clone()) else { return };
        let setup = match self.setup_options() {
            Ok(o) => o,
            Err(e) => {
                self.fail(e, false, 0.0);
                return;
            }
        };
        let dest = match &self.demo_target {
            Some(path) => match Destination::file(path.clone()) {
                Ok(d) => d,
                Err(e) => {
                    self.fail(e.to_string(), false, 0.0);
                    return;
                }
            },
            None => match guard::approve_drive(&drive, self.policy) {
                Ok(a) => Destination::device(a),
                Err(e) => {
                    self.fail(e.to_string(), false, 0.0);
                    return;
                }
            },
        };
        if let Drives::Live(w) = &self.drives {
            w.paused.store(true, Ordering::Relaxed);
        }
        let persistence = (self.persistence_gib > 0).then(|| self.persistence_gib as u64 * GIB);
        let job = Job { boot: boot.clone(), layout: self.layout.clone(), persistence, setup, bad_blocks_passes: if self.check_blocks { self.block_passes } else { 0 } };
        let file_size = self.demo_target.as_ref().map(|_| drive.size);
        let shared = Arc::new(Mutex::new(JobState::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s, c, ctx2) = (shared.clone(), cancel.clone(), ctx.clone());
        let log_from = ingot_core::log::len();
        std::thread::Builder::new()
            .name("flash".into())
            .spawn(move || {
                let opts = FlashOptions { file_size, ..FlashOptions::default() };
                let mut on = |p: &Progress| {
                    lock(&s).progress = Some(p.clone());
                    ctx2.request_repaint();
                };
                let result = job::run(&job, &dest, &opts, &c, &mut on).map_err(|e| (e.to_string(), e.is_cancelled()));
                if let Err((m, _)) = &result {
                    ingot_core::log!("Failed: {m}");
                }
                lock(&s).done = Some(result);
                ctx2.request_repaint();
            })
            .expect("flash thread");
        self.outcome = None;
        self.status_note = None;
        self.running = Some(Running { cancel, shared, image_name: boot.display_name(), drive, started: Instant::now(), log_from });
    }

    fn fail(&mut self, message: String, cancelled: bool, secs: f64) {
        self.outcome = Some(Outcome::Failed { message, cancelled, secs });
        if !cancelled {
            self.modal = Modal::Failure;
        }
    }

    fn poll_job(&mut self) {
        let Some(r) = &self.running else { return };
        let done = lock(&r.shared).done.take();
        if let Some(result) = done {
            let r = self.running.take().expect("job");
            let secs = r.started.elapsed().as_secs_f64();
            let _ = r.log_from;
            match result {
                Ok(report) => self.outcome = Some(Outcome::Done { report, image_name: r.image_name, drive: r.drive, secs }),
                Err((message, cancelled)) => self.fail(message, cancelled, secs),
            }
            if let Drives::Live(w) = &self.drives {
                w.paused.store(false, Ordering::Relaxed);
            }
            self.drive = None;
            self.user_chose_drive = false;
            self.large_ack = false;
            self.refresh_layout();
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) -> bool {
        let (hovering, dropped) = ctx.input(|i| {
            (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| !p.as_os_str().is_empty()))
        });
        if self.running.is_none() {
            if let Some(path) = dropped {
                self.set_image(path);
            }
        }
        hovering && self.running.is_none()
    }

    pub fn start_pressed(&mut self) {
        if self.start_blocker().is_some() {
            return;
        }
        self.large_ack = false;
        self.modal = if matches!(self.effective_boot(), Some(Boot::Windows(_))) { Modal::WindowsOptions } else { Modal::Confirm };
    }

    pub fn confirm_and_start(&mut self, ctx: &egui::Context) {
        self.modal = Modal::None;
        self.start_flash(ctx);
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn finished(&self) -> bool {
        self.outcome.is_some()
    }

    fn main_window(&mut self, ui: &mut egui::Ui, drives: &[Drive], loaded: bool, list_error: Option<&str>) {
        let p = self.palette.clone();
        let busy = self.running.is_some();
        let full = ui.available_width();
        let half = (full - 16.0) / 2.0;
        let choices = self.choices();
        let mut want_image = false;
        let mut want_download = false;

        widgets::section(ui, &p, "Drive properties");
        ui.add_space(8.0);

        let label_id = widgets::field_label(ui, &p, "Device");
        ui.add_enabled_ui(!busy, |ui| {
            let selected = match (&self.drive, list_error) {
                (Some(d), _) => drive_title(d),
                (None, Some(_)) => "No drive can be listed safely".to_string(),
                (None, None) if !loaded => "Looking for drives…".to_string(),
                (None, None) if drives.is_empty() => "No USB stick or SD card found".to_string(),
                (None, None) => format!("{} found, choose one", plural(drives.len(), "drive")),
            };
            let font = FontId::proportional(13.5);
            let shown = widgets::fit_middle(ui, &selected, &font, full - 44.0);
            let mut pick: Option<String> = None;
            let fits: Vec<bool> = drives.iter().map(|d| self.fits(d)).collect();
            let r = egui::ComboBox::from_id_salt("device")
                .width(full)
                .selected_text(RichText::new(shown).color(if self.drive.is_some() { p.text } else { p.muted }))
                .icon(widgets::chevron)
                .show_ui(ui, |ui| {
                    if drives.is_empty() {
                        ui.add_enabled(false, egui::Button::selectable(false, "Plug in a USB stick or SD card"));
                    }
                    for (d, ok) in drives.iter().zip(fits.iter()) {
                        let mut text = drive_title(d);
                        if !ok {
                            text.push_str("  (too small)");
                        }
                        let sel = self.drive.as_ref().is_some_and(|x| x.id == d.id);
                        if ui.add_enabled(*ok, egui::Button::selectable(sel, text)).clicked() {
                            pick = Some(d.id.clone());
                        }
                    }
                })
                .response
                .labelled_by(label_id);
            if let Some(d) = &self.drive {
                r.on_hover_text(format!("{} · {}", d.node, drive_kind_text(d)));
            }
            if let Some(id) = pick {
                self.select_drive(&id);
            }
        });
        ui.add_space(10.0);

        let label_id = widgets::field_label(ui, &p, "Boot selection");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.add_enabled_ui(!busy, |ui| {
                let button_w = 122.0;
                let combo_w = full - button_w - 10.0;
                let image_text = match (&self.boot, &self.image_path) {
                    (Some(b), _) => b.display_name(),
                    (None, Some(path)) => path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    (None, None) => "Disk or ISO image (please select)".to_string(),
                };
                let selected = if self.non_bootable { "Non bootable".to_string() } else { image_text.clone() };
                let font = FontId::proportional(13.5);
                let shown = widgets::fit_middle(ui, &selected, &font, combo_w - 44.0);
                let mut nb = self.non_bootable;
                let r = egui::ComboBox::from_id_salt("boot")
                    .width(combo_w)
                    .selected_text(RichText::new(shown).color(if self.boot.is_none() && !self.non_bootable { p.muted } else { p.text }))
                    .icon(widgets::chevron)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut nb, false, image_text.clone());
                        ui.selectable_value(&mut nb, true, "Non bootable");
                    })
                    .response
                    .labelled_by(label_id);
                if let Some(path) = &self.image_path {
                    r.on_hover_text(path.display().to_string());
                }
                if nb != self.non_bootable {
                    if !nb && self.image_path.is_none() {
                        want_image = true;
                    }
                    self.set_non_bootable(nb);
                }
                let (main, arrow) = widgets::split_button(ui, &p, "SELECT", !busy);
                if main.clicked() {
                    want_image = true;
                }
                egui::Popup::menu(&arrow).show(|ui| {
                    ui.set_min_width(190.0);
                    if ui.button("Select an image…").clicked() {
                        want_image = true;
                    }
                    if ui.button("Download an image…").clicked() {
                        want_download = true;
                    }
                });
            });
        });
        if let Some(e) = &self.boot_error {
            if !self.non_bootable {
                ui.add_space(4.0);
                widgets::error_text(ui, &p, e);
            }
        }
        ui.add_space(10.0);

        match self.effective_boot() {
            Some(Boot::Windows(_)) => {
                let label_id = widgets::field_label(ui, &p, "Image option");
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("image-option")
                        .width(full)
                        .selected_text("Standard Windows installation")
                        .icon(widgets::chevron)
                        .show_ui(ui, |ui| {
                            let _ = ui.selectable_label(true, "Standard Windows installation");
                        })
                        .response
                        .labelled_by(label_id);
                });
                ui.add_space(10.0);
            }
            Some(Boot::Image { live: Some(l), .. }) => {
                let label_id = widgets::field_label(ui, &p, "Persistent partition size");
                let max = self.persistence_max_gib();
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!busy && max > 0, |ui| {
                        ui.spacing_mut().slider_width = full - 150.0;
                        let mut v = self.persistence_gib.min(max.max(1));
                        let r = ui.add(egui::Slider::new(&mut v, 0..=max.max(1)).show_value(false)).labelled_by(label_id);
                        if r.changed() {
                            self.persistence_gib = v.min(max);
                        }
                    });
                    ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                        let text = if max == 0 && self.drive.is_none() {
                            "Choose a drive first".to_string()
                        } else if max == 0 {
                            "No room on this drive".to_string()
                        } else if self.persistence_gib == 0 {
                            "No persistence".to_string()
                        } else {
                            format!("{} GB", self.persistence_gib)
                        };
                        ui.label(RichText::new(text).size(13.0).color(if self.persistence_gib > 0 { p.text } else { p.muted }));
                    });
                });
                if self.persistence_gib > 0 {
                    ui.label(
                        RichText::new(format!("Changes you make in {} are kept on the drive.", l.name)).size(11.5).color(p.muted),
                    );
                }
                ui.add_space(10.0);
            }
            _ => {}
        }

        let locked = choices.as_ref().is_none_or(|c| c.locked_by_image);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.set_width(half);
                let label_id = widgets::field_label(ui, &p, "Partition scheme");
                ui.add_enabled_ui(!busy && !locked, |ui| {
                    let mut scheme = self.layout.scheme;
                    egui::ComboBox::from_id_salt("scheme")
                        .width(half)
                        .selected_text(scheme.label())
                        .icon(widgets::chevron)
                        .show_ui(ui, |ui| {
                            for s in choices.as_ref().map(|c| c.schemes.clone()).unwrap_or_default() {
                                ui.selectable_value(&mut scheme, s, s.label());
                            }
                        })
                        .response
                        .labelled_by(label_id);
                    if scheme != self.layout.scheme {
                        self.layout.scheme = scheme;
                        self.picked.scheme = true;
                        self.refresh_layout();
                    }
                });
            });
            ui.vertical(|ui| {
                ui.set_width(half);
                let label_id = widgets::field_label(ui, &p, "Target system");
                ui.add_enabled_ui(!busy && !locked, |ui| {
                    let mut target = self.layout.target;
                    let targets: Vec<TargetSystem> = choices
                        .as_ref()
                        .and_then(|c| c.targets.iter().find(|(s, _)| *s == self.layout.scheme).map(|(_, t)| t.clone()))
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt("target")
                        .width(half)
                        .selected_text(target.label())
                        .icon(widgets::chevron)
                        .show_ui(ui, |ui| {
                            for t in targets {
                                ui.selectable_value(&mut target, t, t.label());
                            }
                        })
                        .response
                        .labelled_by(label_id);
                    if target != self.layout.target {
                        self.layout.target = target;
                        self.picked.target = true;
                    }
                });
            });
        });

        ui.add_space(20.0);
        widgets::section(ui, &p, "Format options");
        ui.add_space(8.0);

        let label_max = choices.as_ref().map(|c| c.label_max).unwrap_or(0);
        let label_id = widgets::field_label(ui, &p, "Volume label");
        ui.add_enabled_ui(!busy && label_max > 0, |ui| {
            let mut text = self.layout.label.clone();
            let edit = egui::TextEdit::singleline(&mut text)
                .char_limit(label_max.max(1))
                .desired_width(full)
                .min_size(vec2(full, FIELD_H))
                .align(egui::Align2::LEFT_CENTER)
                .margin(egui::Margin::symmetric(14, 0))
                .hint_text(if label_max == 0 { "Taken from the image" } else { "" });
            if ui.add(edit).labelled_by(label_id).changed() {
                self.layout.label = text;
                self.label_edited = true;
            }
        });
        if let Some(e) = self.label_error() {
            ui.add_space(3.0);
            widgets::error_text(ui, &p, &e);
        }
        ui.add_space(10.0);

        let fs_list: Vec<FileSystem> = choices.as_ref().map(|c| c.file_systems.clone()).unwrap_or_default();
        let boot_now = self.effective_boot();
        let (clusters, default_cluster) = match &boot_now {
            Some(b) => job::clusters_for(b, &self.layout, self.drive.as_ref().map(|d| d.size)),
            None => (Vec::new(), 0),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.set_width(half);
                let label_id = widgets::field_label(ui, &p, "File system");
                ui.add_enabled_ui(!busy && fs_list.len() > 1, |ui| {
                    let mut fs = self.layout.fs;
                    let text = if fs_list.is_empty() {
                        if boot_now.is_some() { "Kept from the image".to_string() } else { "Depends on the image".to_string() }
                    } else {
                        fs.label().to_string()
                    };
                    egui::ComboBox::from_id_salt("fs").width(half).selected_text(text).icon(widgets::chevron).show_ui(ui, |ui| {
                        for f in &fs_list {
                            ui.selectable_value(&mut fs, *f, f.label());
                        }
                    }).response.labelled_by(label_id);
                    if fs != self.layout.fs {
                        self.layout.fs = fs;
                        self.picked.fs = true;
                        self.refresh_layout();
                    }
                });
            });
            ui.vertical(|ui| {
                ui.set_width(half);
                let label_id = widgets::field_label(ui, &p, "Cluster size");
                ui.add_enabled_ui(!busy && clusters.len() > 1, |ui| {
                    let mut cl = self.layout.cluster;
                    let text = match (cl, clusters.is_empty()) {
                        (_, true) if boot_now.is_some() && fs_list.is_empty() => "Kept from the image".to_string(),
                        (_, true) => "Depends on the image".to_string(),
                        (Some(c), _) => cluster_text(c, default_cluster),
                        (None, _) => cluster_text(default_cluster, default_cluster),
                    };
                    egui::ComboBox::from_id_salt("cluster").width(half).selected_text(text).icon(widgets::chevron).show_ui(ui, |ui| {
                        for c in &clusters {
                            let value = if *c == default_cluster { None } else { Some(*c) };
                            ui.selectable_value(&mut cl, value, cluster_text(*c, default_cluster));
                        }
                    }).response.labelled_by(label_id);
                    if cl != self.layout.cluster {
                        self.layout.cluster = cl;
                    }
                });
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let check = ui
                .vertical(|ui| {
                    ui.set_width(half);
                    ui.add_space((FIELD_H - 26.0) / 2.0);
                    widgets::check_row(ui, &p, &mut self.check_blocks, "Check device for bad blocks", None, !busy)
                })
                .inner;
            ui.add_enabled_ui(!busy && self.check_blocks, |ui| {
                let mut n = self.block_passes;
                egui::ComboBox::from_id_salt("passes").width(half).selected_text(passes_text(n)).icon(widgets::chevron).show_ui(ui, |ui| {
                    for k in 1..=4u8 {
                        ui.selectable_value(&mut n, k, passes_text(k));
                    }
                }).response.labelled_by(check.id);
                self.block_passes = n;
            });
        });

        if let WriteAccess::Unavailable { why, fix } = &self.access {
            ui.add_space(14.0);
            let (why, fix) = (why.clone(), fix.clone());
            egui::Frame::new()
                .fill(p.bad_soft)
                .stroke(Stroke::new(1.0, p.bad.gamma_multiply(0.5)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(full - 24.0);
                    ui.label(RichText::new(format!("{why} Quit and start Ingot from a terminal with:")).size(12.5).color(p.text));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&fix).monospace().size(12.5).color(p.text));
                        ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                            if widgets::sized_button(ui, &p, "Copy", ButtonKind::Outline, true, 64.0).clicked() {
                                ui.ctx().copy_text(fix.clone());
                            }
                        });
                    });
                });
        }

        ui.add_space(20.0);
        widgets::section(ui, &p, "Status");
        ui.add_space(10.0);
        let (fraction, text, color, spinning) = self.bar_state();
        widgets::status_bar(ui, &p, fraction, &text, color, spinning);
        ui.add_space(14.0);
        let mut log_clicked = false;
        let mut about_clicked = false;
        let mut start = false;
        let mut cancel = false;
        let mut close = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::icon_button(ui, &p, Glyph::Info, "About Ingot", self.modal == Modal::About).clicked() {
                about_clicked = true;
            }
            if widgets::icon_button(ui, &p, Glyph::Download, "Download an image", self.modal == Modal::Download).clicked() && !busy {
                want_download = true;
            }
            if widgets::icon_button(ui, &p, Glyph::Log, "Log", self.modal == Modal::Log).clicked() {
                log_clicked = true;
            }
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if busy {
                    let phase = self.running.as_ref().and_then(|r| lock(&r.shared).progress.as_ref().map(|x| x.phase));
                    let enabled = !matches!(phase, Some(Phase::Syncing | Phase::Ejecting | Phase::Done));
                    if widgets::button(ui, &p, "CANCEL", ButtonKind::Outline, enabled).clicked() {
                        cancel = true;
                    }
                } else if widgets::button(ui, &p, "CLOSE", ButtonKind::Outline, true).clicked() {
                    close = true;
                }
                let blocker = self.start_blocker();
                let r = widgets::button(ui, &p, "START", ButtonKind::Primary, !busy && blocker.is_none());
                if r.clicked() {
                    start = true;
                }
                if let (Some(b), false) = (blocker, busy) {
                    r.on_disabled_hover_text(b);
                }
            });
        });
        ui.add_space(14.0);

        if want_image {
            self.choose_image();
        }
        if want_download {
            self.modal = Modal::Download;
        }
        if log_clicked {
            self.modal = if self.modal == Modal::Log { Modal::None } else { Modal::Log };
        }
        if about_clicked {
            self.modal = Modal::About;
        }
        if start {
            self.start_pressed();
        }
        if cancel {
            if let Some(r) = &self.running {
                r.cancel.store(true, Ordering::SeqCst);
            }
        }
        if close {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn bar_state(&self) -> (Option<f32>, String, egui::Color32, bool) {
        let p = &self.palette;
        if let Some(r) = &self.running {
            let progress = lock(&r.shared).progress.clone();
            let phase = progress.as_ref().map(|x| x.phase).unwrap_or(Phase::Preparing);
            let determinate = matches!(phase, Phase::Writing | Phase::Verifying | Phase::PreparingFiles | Phase::CheckingBlocks);
            let fraction = progress.as_ref().map(|x| x.fraction as f32).unwrap_or(0.0);
            let color = match phase {
                Phase::Verifying => p.good,
                Phase::CheckingBlocks => p.warn,
                _ => p.accent,
            };
            if phase == Phase::Done {
                return (Some(1.0), "DONE".into(), p.good, false);
            }
            let text = match (&progress, determinate) {
                (Some(x), true) => format!("{}: {:.1}%", phase.label(), x.fraction * 100.0),
                _ => phase_text(phase).to_string(),
            };
            return (determinate.then_some(fraction), text, color, !determinate);
        }
        match &self.outcome {
            Some(Outcome::Done { report, .. }) if report.verify_secs.is_some() => (Some(1.0), "DONE · EVERY BYTE VERIFIED".into(), p.good, false),
            Some(Outcome::Done { .. }) => (Some(1.0), "DONE".into(), p.good, false),
            Some(Outcome::Failed { cancelled: true, .. }) => (None, "CANCELLED".into(), p.accent, false),
            Some(Outcome::Failed { .. }) => (None, "FAILED".into(), p.bad, false),
            None => (None, "READY".into(), p.accent, false),
        }
    }

    fn footer(&self, ui: &mut egui::Ui, drives: &[Drive], loaded: bool, list_error: Option<&str>) {
        let p = &self.palette;
        let (text, color) = self.footer_text(drives, loaded, list_error);
        let secs = match (&self.running, &self.outcome) {
            (Some(r), _) => r.started.elapsed().as_secs_f64(),
            (None, Some(Outcome::Done { secs, .. } | Outcome::Failed { secs, .. })) => *secs,
            _ => 0.0,
        };
        ui.horizontal(|ui| {
            let timer = clock_hms(secs);
            let tw = 70.0;
            let font = FontId::proportional(12.5);
            let shown = widgets::fit_middle(ui, &text, &font, ui.available_width() - tw - 12.0);
            let r = ui.add(egui::Label::new(RichText::new(shown).size(12.5).color(color)).truncate());
            if text.len() > 60 {
                r.on_hover_text(&text);
            }
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(timer).size(12.5).color(p.muted));
                if self.policy.allow_ram_disks {
                    ui.label(RichText::new("DEBUG · test disks listed").size(11.0).color(p.warn));
                }
            });
        });
    }

    fn footer_text(&self, drives: &[Drive], loaded: bool, list_error: Option<&str>) -> (String, egui::Color32) {
        let p = &self.palette;
        if let Some(r) = &self.running {
            let progress = lock(&r.shared).progress.clone();
            return match progress {
                Some(x) if matches!(x.phase, Phase::Writing | Phase::Verifying) && x.rate > 1.0 => {
                    (format!("{} to {} · {}", r.image_name, r.drive.name, rate_and_eta(&x)), p.muted)
                }
                Some(x) if x.phase == Phase::Authorizing && cfg!(target_os = "macos") => {
                    ("macOS asks for your password to allow writing to this drive.".into(), p.muted)
                }
                Some(x) if x.phase == Phase::Authorizing => ("Linux asks for your password to allow writing to this drive.".into(), p.muted),
                _ => (format!("{} to {}", r.image_name, r.drive.name), p.muted),
            };
        }
        if let Some((note, bad)) = &self.status_note {
            return (note.clone(), if *bad { p.bad } else { p.muted });
        }
        match &self.outcome {
            Some(Outcome::Done { report, image_name, drive, .. }) => {
                let what = if report.verify_secs.is_some() {
                    format!("{} written to {} and verified.", ingot_core::human_bytes(report.image_bytes), drive.name)
                } else {
                    format!("{} written to {}.", ingot_core::human_bytes(report.image_bytes), drive.name)
                };
                let tail = if report.ejected {
                    " Ejected, safe to remove.".to_string()
                } else if report.eject_note.is_some() {
                    format!(" Eject it in {FILE_MANAGER} before removing it.")
                } else if drive.kind == DriveKind::RamDisk || self.demo_target.is_some() {
                    String::new()
                } else {
                    " Eject it before removing it.".to_string()
                };
                let _ = image_name;
                return (format!("{what}{tail}"), p.good);
            }
            Some(Outcome::Failed { cancelled: true, .. }) => {
                return ("Cancelled. The drive is incomplete; flash it again before using it.".into(), p.warn);
            }
            Some(Outcome::Failed { message, .. }) => return (message.clone(), p.bad),
            None => {}
        }
        if list_error.is_some() {
            return ("Ingot can't tell which disk your system runs from, so it lists none, to be safe. Details in the log.".into(), p.bad);
        }
        if let Some(b) = self.effective_boot() {
            if self.drive.is_some() {
                if matches!(b, Boot::NonBootable) {
                    return (format!("Formats the drive as an empty {} drive", self.layout.fs.label()), p.muted);
                }
                return (format!("Using {}", boot_summary(&b)), p.muted);
            }
        }
        if !loaded {
            return ("Looking for drives…".into(), p.muted);
        }
        (format!("{} found", plural(drives.len(), "device")), p.muted)
    }

    fn windows_modal(&mut self, ctx: &egui::Context) {
        let p = self.palette.clone();
        if self.win.regional && self.regional.is_none() {
            self.regional = Some(unattend::regional_from_this_user());
        }
        let regional_hint = match &self.regional {
            Some(Some(r)) => {
                let keyboards = r.input_locale.split(';').filter(|k| !k.is_empty()).count();
                format!("{} · {} · {} keyboard{}", r.user_locale, r.time_zone, keyboards, if keyboards == 1 { "" } else { "s" })
            }
            Some(None) => "Could not read this computer's settings".to_string(),
            None => "Keyboard, region and time zone from this computer".to_string(),
        };
        let check = self.setup_options();
        let mut close = false;
        let mut go = false;
        let resp = egui::Modal::new(egui::Id::unique("windows-options")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(470.0);
            ui.label(RichText::new("Customize Windows installation?").size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(2.0);
            ui.label(
                RichText::new("Ticked options go into autounattend.xml on the drive. Leave all unticked for a standard setup.")
                    .size(12.5)
                    .color(p.muted),
            );
            ui.add_space(12.0);
            let c = &mut self.win;
            widgets::check_row(ui, &p, &mut c.bypass, "Remove requirement for 4GB+ RAM, Secure Boot and TPM 2.0", None, true);
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.no_online, "Remove requirement for an online Microsoft account", None, true);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.allocate_ui(Vec2::new(250.0, 26.0), |ui| {
                    widgets::check_row(ui, &p, &mut c.local, "Create a local account with username:", None, true);
                });
                let stroke = if c.local { p.border_strong } else { p.border };
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, stroke))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.spacing_mut().interact_size.y = 18.0;
                        let edit = egui::TextEdit::singleline(&mut c.account)
                            .margin(egui::Margin::ZERO)
                            .hint_text("name")
                            .frame(egui::Frame::NONE)
                            .char_limit(20)
                            .text_color(p.text);
                        let r = ui.add_sized([180.0, 18.0], edit);
                        if r.gained_focus() {
                            c.local = true;
                        }
                    });
            });
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.regional, "Set regional options to the same values as this user's", Some(&regional_hint), true);
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.privacy, "Disable data collection (skip privacy questions)", None, true);
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.bitlocker, "Disable BitLocker automatic device encryption", None, true);
            if let Err(e) = &check {
                ui.add_space(8.0);
                widgets::error_text(ui, &p, e);
            }
            ui.add_space(16.0);
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, &p, "OK", ButtonKind::Primary, check.is_ok()).clicked() {
                    go = true;
                }
                ui.add_space(8.0);
                if widgets::button(ui, &p, "Cancel", ButtonKind::Outline, true).clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() {
            close = true;
        }
        if go {
            self.modal = Modal::Confirm;
        } else if close {
            self.modal = Modal::None;
        }
    }

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let p = self.palette.clone();
        let (Some(boot), Some(drive)) = (self.effective_boot(), self.drive.clone()) else {
            self.modal = Modal::None;
            return;
        };
        let mut close = false;
        let mut go = false;
        let resp = egui::Modal::new(egui::Id::unique("confirm")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(450.0);
            ui.label(RichText::new(format!("Erase “{}”?", drive.name)).size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(8.0);
            let what = match &boot {
                Boot::Windows(w) => format!("a Windows installer from {}", w.display_name()),
                Boot::NonBootable => format!("an empty {} drive named “{}”", self.layout.fs.label(), self.layout.label),
                Boot::Image { info, .. } => info.display_name(),
            };
            ui.label(
                RichText::new(format!("Everything on this {} drive will be replaced with {what}.", ingot_core::human_bytes(drive.size)))
                    .size(13.5)
                    .color(p.text),
            );
            if !drive.volumes.is_empty() {
                ui.add_space(6.0);
                let names: Vec<String> = drive.volumes.iter().map(|v| v.rsplit('/').next().unwrap_or(v).to_string()).collect();
                ui.label(RichText::new(format!("Volumes that will be erased: {}", names.join(", "))).size(12.5).color(p.muted));
            }
            ui.add_space(10.0);
            egui::Frame::new().fill(p.bg).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
                ui.set_width(426.0);
                ui.label(RichText::new(layout_line(&boot, &self.layout, self.persistence_gib)).size(12.5).color(p.text));
                ui.label(RichText::new(boots_where(&boot, &self.layout)).size(12.5).color(p.muted));
                if self.check_blocks {
                    ui.label(RichText::new(format!("First checks the whole drive for bad blocks ({}).", passes_text(self.block_passes))).size(12.5).color(p.warn));
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(format!("{} · {}", drive.node, drive_kind_text(&drive))).size(11.5).color(p.faint));
            if drive.large {
                ui.add_space(10.0);
                ui.checkbox(
                    &mut self.large_ack,
                    RichText::new(format!("I understand this {} drive is unusually large and will be erased.", ingot_core::human_bytes(drive.size)))
                        .size(12.5)
                        .color(p.warn),
                );
            }
            ui.add_space(16.0);
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                let allowed = !drive.large || self.large_ack;
                if widgets::button(ui, &p, "Erase and flash", ButtonKind::Danger, allowed).clicked() {
                    go = true;
                }
                ui.add_space(8.0);
                if widgets::button(ui, &p, "Cancel", ButtonKind::Outline, true).clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() {
            close = true;
        }
        if go {
            self.confirm_and_start(ctx);
        } else if close {
            self.modal = Modal::None;
        }
    }

    fn failure_modal(&mut self, ctx: &egui::Context) {
        let p = self.palette.clone();
        let Some(Outcome::Failed { message, .. }) = &self.outcome else {
            self.modal = Modal::None;
            return;
        };
        let message = message.clone();
        let mut close = false;
        let mut log = false;
        let resp = egui::Modal::new(egui::Id::unique("failure")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Flash failed").size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(&message).size(13.5).color(p.text)).wrap());
            ui.add_space(16.0);
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, &p, "OK", ButtonKind::Primary, true).clicked() {
                    close = true;
                }
                ui.add_space(8.0);
                if widgets::button(ui, &p, "Show log", ButtonKind::Outline, true).clicked() {
                    log = true;
                }
            });
        });
        if resp.should_close() || close {
            self.modal = Modal::None;
        }
        if log {
            self.modal = Modal::Log;
        }
    }

    fn log_modal(&mut self, ctx: &egui::Context) {
        let p = self.palette.clone();
        let lines = ingot_core::log::all();
        let mut close = false;
        let resp = egui::Modal::new(egui::Id::unique("log")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Log").size(18.0).color(p.text).family(theme::semibold()));
                ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                    if widgets::sized_button(ui, &p, "Copy", ButtonKind::Outline, !lines.is_empty(), 72.0).clicked() {
                        ui.ctx().copy_text(lines.join("\n"));
                    }
                });
            });
            ui.add_space(10.0);
            egui::Frame::new().fill(p.bg).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.set_width(500.0);
                egui::ScrollArea::vertical().max_height(300.0).min_scrolled_height(300.0).stick_to_bottom(true).show(ui, |ui| {
                    ui.set_width(490.0);
                    if lines.is_empty() {
                        ui.label(RichText::new("Nothing yet.").size(12.0).color(p.muted));
                    }
                    for l in &lines {
                        ui.add(egui::Label::new(RichText::new(l).font(FontId::monospace(11.5)).color(p.text)).wrap());
                    }
                });
            });
            ui.add_space(14.0);
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, &p, "Close", ButtonKind::Primary, true).clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() || close {
            self.modal = Modal::None;
        }
    }

    fn about_modal(&mut self, ctx: &egui::Context) {
        let p = self.palette.clone();
        let mut close = false;
        let resp = egui::Modal::new(egui::Id::unique("about")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new(concat!("Ingot ", env!("CARGO_PKG_VERSION"))).size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(6.0);
            for line in [
                "Boot USB sticks for Windows and Linux, made on a Mac or a Linux PC.",
                "Only removable and external drives are ever listed. Every byte is read back and checked after writing.",
                "Windows mode uses wimlib, loaded at run time.",
            ] {
                ui.add(egui::Label::new(RichText::new(line).size(13.0).color(p.text)).wrap());
                ui.add_space(4.0);
            }
            ui.add_space(12.0);
            ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, &p, "Close", ButtonKind::Primary, true).clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() || close {
            self.modal = Modal::None;
        }
    }

    fn poll_download(&mut self) {
        let mut done = None;
        {
            let mut s = lock(&self.dl.shared);
            if let Some(r) = s.done.take() {
                done = Some(r);
            }
        }
        if let Some(r) = done {
            self.dl.fetching = false;
            match r {
                Ok(path) => {
                    self.modal = Modal::None;
                    self.set_image(path);
                }
                Err(e) => {
                    lock(&self.dl.shared).options = Some((self.dl.choice.clone(), Err(e)));
                }
            }
        }
    }

    fn request_options(&mut self, ctx: &egui::Context) {
        if self.dl.requested.as_ref() == Some(&self.dl.choice) {
            return;
        }
        let choice = self.dl.choice.clone();
        self.dl.requested = Some(choice.clone());
        let shared = self.dl.shared.clone();
        lock(&shared).busy_options = true;
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("download-options".into())
            .spawn(move || {
                let r = download::options(&choice).map_err(|e| e.to_string());
                let mut s = lock(&shared);
                s.options = Some((choice, r));
                s.busy_options = false;
                ctx.request_repaint();
            })
            .expect("download options thread");
    }

    fn download_modal(&mut self, ctx: &egui::Context) {
        let p = self.palette.clone();
        if !self.dl.fetching {
            self.request_options(ctx);
        }
        let (opts, busy, progress) = {
            let s = lock(&self.dl.shared);
            let o = s.options.as_ref().filter(|(c, _)| *c == self.dl.choice).map(|(_, r)| r.clone());
            (o, s.busy_options, s.progress.clone())
        };
        if let Some(Ok(o)) = &opts {
            let c = &mut self.dl.choice;
            let mut changed = false;
            if c.release.is_none() && !o.releases.is_empty() {
                c.release = o.releases.first().cloned();
                changed = true;
            } else if c.release.is_some() && c.edition.is_none() && !o.editions.is_empty() {
                c.edition = o.editions.first().cloned();
                changed = true;
            }
            if c.arch.is_none() && !o.archs.is_empty() {
                c.arch = o.archs.first().cloned();
            }
            if c.language.is_none() && !o.languages.is_empty() {
                c.language = o.languages.iter().find(|l| l.as_str() == "English").or(o.languages.first()).cloned();
            }
            if changed {
                ctx.request_repaint();
            }
        }
        let products = download::products();
        let mut close = false;
        let mut start = false;
        let mut cancel = false;
        let mut browser = false;
        let fetching = self.dl.fetching;
        let resp = egui::Modal::new(egui::Id::unique("download")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Download an image").size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(2.0);
            ui.label(RichText::new("From the official server, checked against its published checksum where there is one.").size(12.5).color(p.muted));
            ui.add_space(12.0);
            let w = 440.0;
            let row = |ui: &mut egui::Ui, label: &str, id: &str, value: &mut Option<String>, list: &[String], enabled: bool| -> bool {
                let label_id = widgets::field_label(ui, &p, label);
                let before = value.clone();
                ui.add_enabled_ui(enabled, |ui| {
                    egui::ComboBox::from_id_salt(id)
                        .width(w)
                        .selected_text(value.clone().unwrap_or_else(|| if list.is_empty() { "…".into() } else { String::new() }))
                        .icon(widgets::chevron)
                        .show_ui(ui, |ui| {
                            for item in list {
                                ui.selectable_value(value, Some(item.clone()), item);
                            }
                        })
                        .response
                        .labelled_by(label_id);
                });
                ui.add_space(8.0);
                before != *value
            };
            let label_id = widgets::field_label(ui, &p, "Version");
            let mut product = self.dl.choice.product.clone();
            ui.add_enabled_ui(!fetching, |ui| {
                egui::ComboBox::from_id_salt("dl-product")
                    .width(w)
                    .selected_text(products.iter().find(|x| x.id == product).map(|x| x.name.clone()).unwrap_or_default())
                    .icon(widgets::chevron)
                    .show_ui(ui, |ui| {
                        for x in &products {
                            ui.selectable_value(&mut product, x.id.clone(), &x.name);
                        }
                    }).response.labelled_by(label_id);
            });
            ui.add_space(8.0);
            if product != self.dl.choice.product {
                self.dl.choice = Choice { product, ..Default::default() };
            }
            let empty = Options::default();
            let o = match &opts {
                Some(Ok(o)) => o,
                _ => &empty,
            };
            let c = &mut self.dl.choice;
            if row(ui, "Release", "dl-release", &mut c.release, &o.releases, !fetching) {
                c.edition = None;
                c.language = None;
                c.arch = None;
            }
            if row(ui, "Edition", "dl-edition", &mut c.edition, &o.editions, !fetching) {
                c.language = None;
            }
            row(ui, "Language", "dl-language", &mut c.language, &o.languages, !fetching);
            row(ui, "Architecture", "dl-arch", &mut c.arch, &o.archs, !fetching);
            match (&opts, busy, &progress, fetching) {
                (_, _, Some(x), true) => {
                    let f = x.total.map(|t| x.bytes as f32 / t.max(1) as f32);
                    let text = if x.verifying {
                        "Checking the SHA-256…".to_string()
                    } else {
                        match x.total {
                            Some(t) => format!("{} of {} · {}", ingot_core::human_bytes(x.bytes), ingot_core::human_bytes(t), ingot_core::human_rate(x.rate)),
                            None => format!("{} · {}", ingot_core::human_bytes(x.bytes), ingot_core::human_rate(x.rate)),
                        }
                    };
                    widgets::status_bar(ui, &p, f, &text, p.accent, f.is_none());
                }
                (_, _, _, true) => widgets::status_bar(ui, &p, None, "Starting the download…", p.accent, true),
                (Some(Err(e)), _, _, _) => widgets::error_text(ui, &p, e),
                (_, true, _, _) => {
                    ui.label(RichText::new("Asking the server…").size(12.5).color(p.muted));
                }
                _ => {
                    ui.label(RichText::new(format!("Saved to {}", tilde(&self.dl.dir))).size(12.0).color(p.muted));
                }
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.link(RichText::new("Open the download page").size(12.5)).clicked() {
                    browser = true;
                }
                ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                    let ready = !fetching && self.dl.choice.release.is_some() && self.dl.choice.arch.is_some();
                    if fetching {
                        if widgets::button(ui, &p, "Cancel", ButtonKind::Outline, true).clicked() {
                            cancel = true;
                        }
                    } else {
                        if widgets::button(ui, &p, "Download", ButtonKind::Primary, ready).clicked() {
                            start = true;
                        }
                        ui.add_space(8.0);
                        if widgets::button(ui, &p, "Close", ButtonKind::Outline, true).clicked() {
                            close = true;
                        }
                    }
                });
            });
        });
        if (resp.should_close() && !fetching) || close {
            self.modal = Modal::None;
        }
        if cancel {
            self.dl.cancel.store(true, Ordering::SeqCst);
        }
        if browser {
            open_url(download::browser_page(&self.dl.choice.product));
        }
        if start {
            self.dl.fetching = true;
            self.dl.cancel = Arc::new(AtomicBool::new(false));
            let (choice, shared, cancel, dir, ctx2) = (self.dl.choice.clone(), self.dl.shared.clone(), self.dl.cancel.clone(), self.dl.dir.clone(), ctx.clone());
            lock(&shared).progress = None;
            std::thread::Builder::new()
                .name("download".into())
                .spawn(move || {
                    let result = download::resolve(&choice).and_then(|r| {
                        ingot_core::log!("Download {} from {}", r.file_name, r.source);
                        download::fetch(&r, &dir, &cancel, &mut |x| {
                            lock(&shared).progress = Some(x.clone());
                            ctx2.request_repaint();
                        })
                    });
                    if let Err(e) = &result {
                        ingot_core::log!("Download failed: {e}");
                    }
                    lock(&shared).done = Some(result.map_err(|e| e.to_string()));
                    ctx2.request_repaint();
                })
                .expect("download thread");
        }
        if fetching || busy {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn fit_window(&mut self, ctx: &egui::Context, used: f32) {
        if self.probe.is_some() {
            return;
        }
        let want = used.ceil();
        if (want - self.last_height).abs() > 1.0 {
            self.last_height = want;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(WIDTH, want)));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frames += 1;
        if let Some(t0) = self.probe {
            if self.frames == 1 {
                ctx.request_repaint();
            } else if self.frames == 2 {
                println!("first_frame_ms {:.1}", t0.elapsed().as_secs_f64() * 1000.0);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        let dark = ui.visuals().dark_mode;
        if dark != self.dark {
            self.dark = dark;
            self.palette = Palette::for_mode(dark);
        }
        self.poll_job();
        self.poll_download();
        let (drives, loaded, list_error) = self.sync_drives();
        let hovering = self.handle_drops(&ctx);
        if self.running.is_none() && self.modal == Modal::None {
            let open = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O));
            if open {
                self.choose_image();
            }
        }

        let p = self.palette.clone();
        let mut used = 0.0;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::ZERO)).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 24, right: 24, top: 18, bottom: 0 }).show(ui, |ui| {
                self.main_window(ui, &drives, loaded, list_error.as_deref());
            });
            let top = ui.cursor().top();
            let rect = egui::Rect::from_min_size(egui::pos2(0.0, top), vec2(ui.max_rect().width(), 30.0));
            ui.painter().rect_filled(rect, CornerRadius::ZERO, p.footer);
            ui.painter().line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, p.border));
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(14.0, 0.0))), |ui| {
                ui.set_min_height(30.0);
                self.footer(ui, &drives, loaded, list_error.as_deref());
            });
            used = rect.bottom();
        });
        self.fit_window(&ctx, used);

        match self.modal {
            Modal::WindowsOptions => self.windows_modal(&ctx),
            Modal::Confirm => self.confirm_modal(&ctx),
            Modal::Download => self.download_modal(&ctx),
            Modal::Log => self.log_modal(&ctx),
            Modal::About => self.about_modal(&ctx),
            Modal::Failure => self.failure_modal(&ctx),
            Modal::None => {}
        }
        if hovering {
            widgets::drop_overlay(&ctx, &p);
        }
        if let Some(r) = &self.running {
            let phase = lock(&r.shared).progress.as_ref().map(|x| x.phase);
            let wait = if matches!(phase, Some(Phase::Writing | Phase::Verifying | Phase::PreparingFiles)) { 250 } else { 50 };
            ctx.request_repaint_after(Duration::from_millis(wait));
        }
    }
}

fn file_dialog_available() -> bool {
    let has = |name: &str| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()));
    has("zenity") || has("kdialog") || std::path::Path::new("/usr/libexec/xdg-desktop-portal").exists() || std::path::Path::new("/usr/lib/xdg-desktop-portal").exists()
}

fn passes_text(n: u8) -> String {
    if n == 1 { "1 pass".into() } else { format!("{n} passes") }
}

fn tilde(path: &std::path::Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if path.starts_with(&home) => format!("~/{}", path.strip_prefix(&home).map(|p| p.display().to_string()).unwrap_or_default()),
        _ => path.display().to_string(),
    }
}

fn open_url(url: &str) {
    let tool = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(tool).arg(url).spawn();
}

fn boot_kind(b: &Boot) -> &'static str {
    match b {
        Boot::Windows(_) => "Windows installer",
        Boot::Image { live: Some(_), .. } => "live image with persistence support",
        Boot::Image { .. } => "disk image",
        Boot::NonBootable => "non bootable",
    }
}

fn boot_summary(b: &Boot) -> String {
    match b {
        Boot::Windows(w) => format!("{} · Windows {} installer · {}", w.display_name(), w.arch_label(), ingot_core::human_bytes(w.file_size)),
        Boot::Image { info, live } => {
            let size = info.image_size.map(ingot_core::human_bytes).unwrap_or_else(|| "size known after writing".into());
            match (live, &info.inner_name) {
                (Some(l), _) => format!("{} · {} · {size}", info.display_name(), l.name),
                (None, Some(inner)) => format!("{} · {inner} inside · {size}", info.display_name()),
                (None, None) if info.format.is_compressed() => format!("{} · {size} · {}", info.display_name(), info.format.label()),
                (None, None) => format!("{} · {size}", info.display_name()),
            }
        }
        Boot::NonBootable => "Non bootable: the drive is formatted as an empty drive".into(),
    }
}

fn layout_line(b: &Boot, l: &Layout, persistence_gib: u32) -> String {
    match b {
        Boot::Image { .. } => {
            let mut s = format!("Written byte for byte · {} · {}", l.scheme.label(), l.target.label());
            if persistence_gib > 0 {
                s.push_str(&format!(" · {persistence_gib} GB persistent partition"));
            }
            s
        }
        _ => format!("{} · {} · {} · label “{}”", l.scheme.label(), l.target.label(), l.fs.label(), l.label),
    }
}

fn boots_where(b: &Boot, l: &Layout) -> String {
    match (b, l.target) {
        (Boot::NonBootable, _) => "A plain drive for files. It does not boot.".into(),
        (Boot::Windows(_), TargetSystem::Uefi) => "Boots PCs with UEFI firmware, which is nearly every PC made since 2012.".into(),
        (Boot::Windows(_), _) => "Boots both UEFI PCs and older BIOS PCs.".into(),
        (_, TargetSystem::Uefi) => "Boots the way the image was built: UEFI PCs.".into(),
        (_, TargetSystem::Bios) => "Boots the way the image was built: BIOS PCs, or UEFI with CSM.".into(),
        (_, TargetSystem::BiosOrUefi) => "Boots the way the image was built: BIOS and UEFI PCs.".into(),
    }
}

fn cluster_text(c: u32, default: u32) -> String {
    let base = if c >= 1024 && c % 1024 == 0 { format!("{} kilobytes", c / 1024) } else { format!("{c} bytes") };
    if c == default { format!("{base} (Default)") } else { base }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

fn drive_title(d: &Drive) -> String {
    format!("{} ({}) [{}]", d.name, d.id, ingot_core::human_bytes(d.size))
}

fn drive_kind_text(d: &Drive) -> String {
    let bus = if d.bus.is_empty() || d.kind.is_test_disk() { String::new() } else { format!("{} · ", d.bus) };
    format!("{bus}{}", d.kind.label())
}

fn phase_text(phase: Phase) -> &'static str {
    match phase {
        Phase::Preparing => "Checking the drive…",
        Phase::PreparingFiles => "Preparing Windows files…",
        Phase::Unmounting => "Unmounting volumes…",
        Phase::Authorizing => "Opening the drive…",
        Phase::Writing => "Writing…",
        Phase::Syncing => "Flushing to the drive…",
        Phase::Verifying => "Verifying…",
        Phase::Ejecting => "Ejecting…",
        Phase::CheckingBlocks => "Checking for bad blocks…",
        Phase::Done => "Done",
    }
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn clock_hms(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn rate_and_eta(p: &Progress) -> String {
    let rate = ingot_core::human_rate(p.rate);
    if p.rate > 1.0 && p.fraction > 0.0 && p.fraction < 1.0 {
        let left = match p.total {
            Some(t) => (t.saturating_sub(p.bytes)) as f64 / p.rate,
            None => p.elapsed.as_secs_f64() * (1.0 - p.fraction) / p.fraction,
        };
        format!("{rate} · {} left", clock(left))
    } else {
        rate
    }
}

pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Ingot")
            .with_inner_size([WIDTH, 640.0])
            .with_resizable(false)
            .with_drag_and_drop(true),
        centered: true,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

pub fn run_gui(debug: bool, initial: Option<PathBuf>, probe: Option<Instant>) -> eframe::Result {
    let policy = Policy { allow_ram_disks: debug };
    eframe::run_native("Ingot", native_options(), Box::new(move |cc| Ok(Box::new(App::new(cc, policy, probe, initial)))))
}
