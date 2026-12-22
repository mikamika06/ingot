#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod theme;
mod widgets;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, CornerRadius, Layout, RichText, Stroke, Vec2};
use ingot_core::unattend::{self, RegionalSettings, WindowsSetupOptions};
use ingot_core::windows::{self, WindowsIso};
use ingot_core::{Destination, Drive, DriveKind, FlashOptions, ImageInfo, Phase, Policy, Progress, Report, guard, image};

use theme::Palette;
use widgets::{Icon, ButtonKind};

#[cfg(target_os = "macos")]
const TEST_DISKS_PILL: &str = "DEBUG · test disks listed";
#[cfg(not(target_os = "macos"))]
const TEST_DISKS_PILL: &str = "DEBUG · loop devices listed";
#[cfg(target_os = "macos")]
const FILE_MANAGER: &str = "Finder";
#[cfg(not(target_os = "macos"))]
const FILE_MANAGER: &str = "your file manager";

const IMAGE_EXTENSIONS: [&str; 11] = ["img", "iso", "raw", "bin", "dd", "gz", "xz", "zst", "zstd", "bz2", "zip"];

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
                            Err(_) => true,
                        };
                        match result {
                            Ok(list) => {
                                st.drives = list;
                                st.error = None;
                            }
                            Err(e) => {
                                st.drives.clear();
                                st.error = Some(e.to_string());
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

#[derive(Default)]
struct JobState {
    progress: Option<Progress>,
    done: Option<Result<Report, (String, bool)>>,
}

struct Job {
    cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<JobState>>,
    image_name: String,
    drive: Drive,
}

enum Outcome {
    Done { report: Report, image_name: String, drive: Drive },
    Failed { message: String, cancelled: bool },
}

#[derive(PartialEq, Eq)]
enum Modal {
    None,
    PickDrive,
    WindowsOptions,
    Confirm,
}

#[derive(Default)]
struct WinChoices {
    bypass: bool,
    no_online: bool,
    local: bool,
    account: String,
    regional: bool,
    privacy: bool,
    bitlocker: bool,
}

struct App {
    policy: Policy,
    palette: Palette,
    dark: bool,
    image: Option<ImageInfo>,
    image_error: Option<String>,
    drive: Option<Drive>,
    picked: Option<String>,
    user_chose_drive: bool,
    large_ack: bool,
    modal: Modal,
    watch: Watch,
    job: Option<Job>,
    outcome: Option<Outcome>,
    probe: Option<Instant>,
    frames: u64,
    tour: Option<Tour>,
    windows: Option<WindowsIso>,
    win: WinChoices,
    regional: Option<Option<RegionalSettings>>,
    windows_shown: bool,
}

struct Tour {
    step: u8,
    at: Instant,
}

fn tour_mark(name: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "TOUR {name}");
    let _ = out.flush();
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, policy: Policy, probe: Option<Instant>, initial: Option<PathBuf>) -> App {
        theme::install_fonts(&cc.egui_ctx);
        let dark = cc.egui_ctx.global_style().visuals.dark_mode;
        theme::install_style(&cc.egui_ctx);
        let mut app = App {
            policy,
            palette: Palette::for_mode(dark),
            dark,
            image: None,
            image_error: None,
            drive: None,
            picked: None,
            user_chose_drive: false,
            large_ack: false,
            modal: Modal::None,
            watch: Watch::start(cc.egui_ctx.clone(), policy),
            job: None,
            outcome: None,
            probe,
            frames: 0,
            tour: None,
            windows: None,
            win: WinChoices::default(),
            regional: None,
            windows_shown: false,
        };
        if policy.allow_ram_disks && std::env::var_os("INGOT_TOUR").is_some() {
            app.tour = Some(Tour { step: 0, at: Instant::now() });
        }
        match std::env::var("INGOT_THEME").as_deref() {
            Ok("dark") => cc.egui_ctx.set_theme(egui::ThemePreference::Dark),
            Ok("light") => cc.egui_ctx.set_theme(egui::ThemePreference::Light),
            _ => {}
        }
        if let Some(path) = initial {
            app.set_image(path);
        }
        app
    }

    fn set_image(&mut self, path: PathBuf) {
        match image::inspect(&path) {
            Ok(info) => {
                self.windows = if info.format == image::Format::Raw { windows::inspect(&info.path).ok().flatten() } else { None };
                self.image = Some(info);
                self.image_error = None;
            }
            Err(e) => {
                self.image = None;
                self.windows = None;
                self.image_error = Some(e.to_string());
            }
        }
    }

    fn choose_image(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Choose an image to flash")
            .add_filter("Disk images", &IMAGE_EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_file();
        if let Some(path) = picked {
            self.set_image(path);
        }
    }

    fn sync_drives(&mut self) -> (Vec<Drive>, bool, Option<String>) {
        let st = lock(&self.watch.state);
        let drives = st.drives.clone();
        let loaded = st.loaded;
        let error = st.error.clone();
        drop(st);
        if let Some(sel) = &self.drive {
            let still = drives.iter().find(|d| d.id == sel.id && d.size == sel.size && d.name == sel.name).cloned();
            match still {
                Some(d) => self.drive = Some(d),
                None => {
                    self.drive = None;
                    self.user_chose_drive = false;
                    self.large_ack = false;
                }
            }
        }
        if self.drive.is_none() && !self.user_chose_drive && drives.len() == 1 && !drives[0].large && self.fits(&drives[0]) {
            self.drive = Some(drives[0].clone());
        }
        (drives, loaded, error)
    }

    fn fits(&self, d: &Drive) -> bool {
        if let Some(w) = &self.windows {
            return d.size >= w.min_drive_size();
        }
        match self.image.as_ref().and_then(|i| i.image_size) {
            Some(size) => size.div_ceil(d.block_size) * d.block_size <= d.size,
            None => true,
        }
    }

    fn ready(&self) -> bool {
        match (&self.image, &self.drive) {
            (Some(_), Some(d)) => self.fits(d),
            _ => false,
        }
    }

    fn start_flash(&mut self, ctx: &egui::Context) {
        let (Some(image), Some(drive)) = (self.image.clone(), self.drive.clone()) else { return };
        let win = self.windows.clone();
        let setup = match self.setup_options() {
            Ok(o) => o,
            Err(e) => {
                self.outcome = Some(Outcome::Failed { message: e, cancelled: false });
                return;
            }
        };
        let approved = match guard::approve_drive(&drive, self.policy) {
            Ok(a) => a,
            Err(e) => {
                self.outcome = Some(Outcome::Failed { message: e.to_string(), cancelled: false });
                return;
            }
        };
        self.watch.paused.store(true, Ordering::Relaxed);
        let shared = Arc::new(Mutex::new(JobState::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s, c, ctx2) = (shared.clone(), cancel.clone(), ctx.clone());
        let img = image.clone();
        std::thread::Builder::new()
            .name("flash".into())
            .spawn(move || {
                let dest = Destination::device(approved);
                let opts = FlashOptions::default();
                let mut on = |p: &Progress| {
                    lock(&s).progress = Some(p.clone());
                    ctx2.request_repaint();
                };
                let result = match &win {
                    Some(w) => windows::flash_windows(w, &setup, &dest, &opts, &c, &mut on),
                    None => ingot_core::flash(&img, &dest, &opts, &c, &mut on),
                }
                .map_err(|e| (e.to_string(), e.is_cancelled()));
                lock(&s).done = Some(result);
                ctx2.request_repaint();
            })
            .expect("flash thread");
        self.job = Some(Job { cancel, shared, image_name: image.display_name(), drive });
    }

    fn run_tour(&mut self, ctx: &egui::Context) {
        let Some(t) = &self.tour else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        let since = t.at.elapsed().as_secs_f64();
        let step = t.step;
        let next = |app: &mut App, name: Option<&str>| {
            if let Some(n) = name {
                tour_mark(n);
            }
            if let Some(t) = &mut app.tour {
                t.step += 1;
                t.at = Instant::now();
            }
        };
        match step {
            0 if since > 1.5 && self.drive.is_some() && self.image.is_some() => next(self, Some("setup")),
            1 if since > 2.5 => {
                self.picked = self.drive.as_ref().map(|d| d.id.clone());
                self.modal = Modal::PickDrive;
                next(self, None);
            }
            2 if since > 0.6 => next(self, Some("picker")),
            3 if since > 2.5 && self.windows.is_some() && !self.windows_shown => {
                self.win = WinChoices {
                    bypass: true,
                    no_online: true,
                    local: true,
                    account: "Sam".into(),
                    privacy: true,
                    bitlocker: true,
                    ..WinChoices::default()
                };
                self.modal = Modal::WindowsOptions;
                if let Some(t) = &mut self.tour {
                    t.step = 20;
                    t.at = Instant::now();
                }
            }
            20 if since > 0.8 => {
                tour_mark("options");
                if let Some(t) = &mut self.tour {
                    t.step = 3;
                    t.at = Instant::now();
                }
                self.windows_shown = true;
            }
            3 if since > 2.5 => {
                self.modal = Modal::Confirm;
                next(self, None);
            }
            4 if since > 0.6 => next(self, Some("confirm")),
            5 if since > 2.5 => {
                self.modal = Modal::None;
                if self.drive.as_ref().is_some_and(|d| d.kind.is_test_disk()) {
                    self.start_flash(ctx);
                    next(self, None);
                } else {
                    tour_mark("abort");
                    self.tour = None;
                }
            }
            6 => {
                let writing = self.job.as_ref().and_then(|j| lock(&j.shared).progress.clone());
                if writing.is_some_and(|p| p.phase == Phase::Writing && (p.fraction > 0.3 || p.elapsed.as_secs_f64() > 2.0)) {
                    next(self, Some("writing"));
                } else if self.outcome.is_some() {
                    next(self, None);
                }
            }
            7 if self.outcome.is_some() => next(self, None),
            8 if since > 0.8 => next(self, Some("done")),
            9 if since > 2.5 => {
                self.tour = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        let done = lock(&job.shared).done.take();
        if let Some(result) = done {
            let job = self.job.take().expect("job");
            self.outcome = Some(match result {
                Ok(report) => Outcome::Done { report, image_name: job.image_name, drive: job.drive },
                Err((message, cancelled)) => Outcome::Failed { message, cancelled },
            });
            self.watch.paused.store(false, Ordering::Relaxed);
            self.drive = None;
            self.user_chose_drive = false;
            self.large_ack = false;
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) -> bool {
        let (hovering, dropped) = ctx.input(|i| {
            (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| !p.as_os_str().is_empty()))
        });
        if self.job.is_none() && self.outcome.is_none() {
            if let Some(path) = dropped {
                self.set_image(path);
            }
        }
        hovering && self.job.is_none() && self.outcome.is_none()
    }

    fn header(&self, ui: &mut egui::Ui) {
        let p = &self.palette;
        ui.horizontal(|ui| {
            widgets::logo(ui, p);
            ui.add_space(6.0);
            ui.label(RichText::new("Ingot").size(15.0).color(p.text).family(theme::semibold()));
            if self.policy.allow_ram_disks {
                ui.add_space(8.0);
                widgets::pill(ui, p, TEST_DISKS_PILL, p.warn);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(12.0).color(p.faint));
            });
        });
    }

    fn setup_screen(&mut self, ui: &mut egui::Ui, drives: &[Drive], loaded: bool, list_error: Option<&str>) {
        let p = self.palette.clone();
        let avail = ui.available_rect_before_wrap();
        let footer_h = 26.0;
        let gap = 34.0;
        let card_w = ((avail.width() - 2.0 * gap) / 3.0).max(150.0);
        let card_h = (avail.height() - footer_h - 10.0).clamp(220.0, 300.0);
        let top = avail.top() + ((avail.height() - footer_h - card_h) / 2.0).max(0.0);
        let rects: Vec<egui::Rect> = (0..3)
            .map(|i| {
                let x = avail.left() + i as f32 * (card_w + gap);
                egui::Rect::from_min_size(egui::pos2(x, top), Vec2::new(card_w, card_h))
            })
            .collect();

        for i in 0..2 {
            let a = rects[i].right_center();
            let b = rects[i + 1].left_center();
            widgets::connector(ui.painter(), a, b, &p);
        }

        let image_done = self.image.is_some();
        let drive_done = self.drive.is_some();
        let ready = self.ready();

        let mut want_choose_image = false;
        let mut want_pick_drive = false;
        let mut want_flash = false;

        widgets::card(ui, rects[0], &p, image_done, |ui| {
            widgets::step_title(ui, &p, 1, "Image", image_done);
            widgets::big_icon(ui, &p, Icon::Image, image_done);
            match (&self.image, &self.image_error) {
                (Some(info), _) if self.windows.is_some() => {
                    let w = self.windows.as_ref().expect("windows");
                    widgets::primary_line(ui, &p, &info.display_name());
                    widgets::secondary_line(
                        ui,
                        &p,
                        &format!("Windows {} installer · {}", w.arch_label(), ingot_core::human_bytes(w.file_size)),
                    );
                    widgets::secondary_line(ui, &p, "Written as a FAT32 drive for UEFI");
                }
                (Some(info), _) => {
                    widgets::primary_line(ui, &p, &info.display_name());
                    let size = info.image_size.map(ingot_core::human_bytes).unwrap_or_else(|| "size known after writing".into());
                    let detail = match &info.inner_name {
                        Some(inner) => format!("{} · {} inside .zip", size, inner),
                        None if info.format.is_compressed() => format!("{} · {}", size, info.format.label()),
                        None => size,
                    };
                    widgets::secondary_line(ui, &p, &detail);
                }
                (None, Some(err)) => {
                    widgets::error_text(ui, &p, err);
                }
                (None, None) => {
                    widgets::secondary_line(ui, &p, ".img or .iso, also compressed");
                    widgets::secondary_line(ui, &p, ".gz .xz .zst .bz2 .zip");
                }
            }
            widgets::bottom(ui, |ui| {
                let label = if image_done { "Change image" } else { "Choose image…" };
                if widgets::button(ui, &p, label, ButtonKind::Outline, true).clicked() {
                    want_choose_image = true;
                }
            });
        });

        widgets::card(ui, rects[1], &p, drive_done, |ui| {
            widgets::step_title(ui, &p, 2, "Drive", drive_done);
            widgets::big_icon(ui, &p, Icon::Drive, drive_done);
            match &self.drive {
                Some(d) => {
                    widgets::primary_line(ui, &p, &d.name);
                    widgets::secondary_line(ui, &p, &format!("{} · {}", ingot_core::human_bytes(d.size), drive_kind_text(d)));
                    if !self.fits(d) {
                        widgets::error_text(ui, &p, "The image is larger than this drive.");
                    }
                }
                None if !loaded => widgets::secondary_line(ui, &p, "Looking for drives…"),
                None if list_error.is_some() => widgets::error_text(ui, &p, list_error.unwrap_or_default()),
                None if drives.is_empty() => widgets::secondary_line(ui, &p, "Plug in a USB stick or SD card"),
                None => widgets::secondary_line(ui, &p, &format!("{} available", plural(drives.len(), "drive"))),
            }
            widgets::bottom(ui, |ui| {
                let label = if drive_done { "Change drive" } else { "Choose drive…" };
                if widgets::button(ui, &p, label, ButtonKind::Outline, true).clicked() {
                    want_pick_drive = true;
                }
            });
        });

        widgets::card(ui, rects[2], &p, false, |ui| {
            widgets::step_title(ui, &p, 3, "Flash", false);
            widgets::big_icon(ui, &p, Icon::Flash, ready);
            widgets::secondary_line(ui, &p, "Writes the image, then reads");
            widgets::secondary_line(ui, &p, "it back to verify every byte.");
            widgets::bottom(ui, |ui| {
                if widgets::button(ui, &p, "Flash", ButtonKind::Primary, ready).clicked() {
                    want_flash = true;
                }
            });
        });

        let footer = egui::Rect::from_min_size(egui::pos2(avail.left(), avail.bottom() - footer_h), Vec2::new(avail.width(), footer_h));
        ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new("Drop an image file anywhere in this window.").size(12.0).color(p.faint));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("Internal and system disks are never shown.").size(12.0).color(p.faint));
                });
            });
        });

        if want_choose_image {
            self.choose_image();
        }
        if want_pick_drive {
            self.picked = self.drive.as_ref().map(|d| d.id.clone());
            self.modal = Modal::PickDrive;
        }
        if want_flash && self.ready() {
            self.large_ack = false;
            self.modal = if self.windows.is_some() { Modal::WindowsOptions } else { Modal::Confirm };
        }
    }

    fn pick_drive_modal(&mut self, ctx: &egui::Context, drives: &[Drive], loaded: bool) {
        let p = self.palette.clone();
        let mut close = false;
        let mut choose: Option<Drive> = None;
        let fits: Vec<bool> = drives.iter().map(|d| self.fits(d)).collect();
        let resp = egui::Modal::new(egui::Id::unique("pick-drive")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new("Choose a drive").size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(2.0);
            ui.label(RichText::new("Everything on the drive you pick will be erased.").size(12.5).color(p.muted));
            ui.add_space(12.0);
            if drives.is_empty() {
                widgets::empty_drives(ui, &p, loaded);
            } else {
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for (d, ok) in drives.iter().zip(fits.iter()) {
                        let selected = self.picked.as_deref() == Some(d.id.as_str());
                        let r = widgets::drive_row(ui, &p, d, selected, *ok);
                        if r.clicked() && *ok {
                            self.picked = Some(d.id.clone());
                        }
                        if r.double_clicked() && *ok {
                            choose = Some(d.clone());
                        }
                        ui.add_space(6.0);
                    }
                });
            }
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let sel = self.picked.as_ref().and_then(|id| drives.iter().zip(fits.iter()).find(|(d, ok)| &d.id == id && **ok)).map(|(d, _)| d.clone());
                if widgets::button(ui, &p, "Select", ButtonKind::Primary, sel.is_some()).clicked() {
                    choose = sel;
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
        if let Some(d) = choose {
            self.drive = Some(d);
            self.user_chose_drive = true;
            self.modal = Modal::None;
        } else if close {
            self.modal = Modal::None;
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
            ui.label(RichText::new("Windows setup options").size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(2.0);
            ui.label(
                RichText::new("Ticked options go into autounattend.xml on the drive. Leave all unticked for a standard setup.")
                    .size(12.5)
                    .color(p.muted),
            );
            ui.add_space(12.0);
            let c = &mut self.win;
            widgets::check_row(ui, &p, &mut c.bypass, "Remove the TPM 2.0, Secure Boot and 4 GB RAM requirements", None, true);
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.no_online, "Remove the online Microsoft account requirement", None, true);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.allocate_ui(Vec2::new(172.0, 26.0), |ui| {
                    widgets::check_row(ui, &p, &mut c.local, "Create a local account", None, true);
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
                            .hint_text("account name")
                            .frame(egui::Frame::NONE)
                            .char_limit(20)
                            .text_color(p.text);
                        let r = ui.add_sized([170.0, 18.0], edit);
                        if r.gained_focus() {
                            c.local = true;
                        }
                    });
            });
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.regional, "Use this computer's regional settings", Some(&regional_hint), true);
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.privacy, "Turn off data collection and skip the privacy questions", None, true);
            ui.add_space(4.0);
            widgets::check_row(ui, &p, &mut c.bitlocker, "Turn off automatic BitLocker device encryption", None, true);
            if let Err(e) = &check {
                ui.add_space(8.0);
                widgets::error_text(ui, &p, e);
            }
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, &p, "Continue", ButtonKind::Primary, check.is_ok()).clicked() {
                    go = true;
                }
                ui.add_space(8.0);
                if widgets::button(ui, &p, "Back", ButtonKind::Outline, true).clicked() {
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
        let (Some(image), Some(drive)) = (self.image.clone(), self.drive.clone()) else {
            self.modal = Modal::None;
            return;
        };
        let mut close = false;
        let mut go = false;
        let resp = egui::Modal::new(egui::Id::unique("confirm")).frame(widgets::modal_frame(&p)).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new(format!("Erase “{}”?", drive.name)).size(18.0).color(p.text).family(theme::semibold()));
            ui.add_space(8.0);
            ui.label(
                RichText::new(if self.windows.is_some() {
                    format!(
                        "Everything on this {} drive will be replaced with a Windows installer from {}.",
                        ingot_core::human_bytes(drive.size),
                        image.display_name()
                    )
                } else {
                    format!(
                        "Everything on this {} drive will be replaced with {}.",
                        ingot_core::human_bytes(drive.size),
                        image.display_name()
                    )
                })
                .size(13.5)
                .color(p.text),
            );
            if !drive.volumes.is_empty() {
                ui.add_space(6.0);
                let names: Vec<String> = drive.volumes.iter().map(|v| v.rsplit('/').next().unwrap_or(v).to_string()).collect();
                ui.label(RichText::new(format!("Volumes that will be erased: {}", names.join(", "))).size(12.5).color(p.muted));
            }
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{} · {}", drive.node, drive_kind_text(&drive))).size(12.0).color(p.faint));
            if drive.large {
                ui.add_space(10.0);
                ui.checkbox(
                    &mut self.large_ack,
                    RichText::new(format!(
                        "I understand this {} drive is unusually large and will be erased.",
                        ingot_core::human_bytes(drive.size)
                    ))
                    .size(12.5)
                    .color(p.warn),
                );
            }
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
            self.modal = Modal::None;
            self.start_flash(ctx);
        } else if close {
            self.modal = Modal::None;
        }
    }

    fn flashing_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette.clone();
        let Some(job) = &self.job else { return };
        let progress = lock(&job.shared).progress.clone();
        let phase = progress.as_ref().map(|x| x.phase).unwrap_or(Phase::Preparing);
        let mut cancel_clicked = false;
        widgets::centered_column(ui, 520.0, |ui| {
            ui.label(RichText::new(format!("Flashing {}", job.image_name)).size(20.0).color(p.text).family(theme::semibold()));
            ui.add_space(2.0);
            ui.label(
                RichText::new(format!("to {} · {}", job.drive.name, ingot_core::human_bytes(job.drive.size)))
                    .size(13.0)
                    .color(p.muted),
            );
            ui.add_space(22.0);
            let determinate = matches!(phase, Phase::Writing | Phase::Verifying | Phase::PreparingFiles);
            let fraction = progress.as_ref().map(|x| x.fraction as f32).unwrap_or(0.0);
            let color = if phase == Phase::Verifying { p.good } else { p.accent };
            widgets::progress_bar(ui, &p, if determinate { Some(fraction) } else { None }, color);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let left = match (&progress, determinate) {
                    (Some(x), true) => format!("{} · {:.0}%", phase.label(), x.fraction * 100.0),
                    _ => phase_text(phase).to_string(),
                };
                ui.label(RichText::new(left).size(13.5).color(p.text).family(theme::semibold()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let (Some(x), true) = (&progress, determinate && phase != Phase::PreparingFiles) {
                        ui.label(RichText::new(rate_and_eta(x)).size(13.0).color(p.muted));
                    }
                });
            });
            if cfg!(target_os = "macos") && phase == Phase::Authorizing {
                ui.add_space(6.0);
                ui.label(RichText::new("macOS may ask for your password to allow writing to the drive.").size(12.5).color(p.muted));
            }
            ui.add_space(26.0);
            ui.vertical_centered(|ui| {
                let enabled = !matches!(phase, Phase::Syncing | Phase::Ejecting | Phase::Done);
                if widgets::button(ui, &p, "Cancel", ButtonKind::Outline, enabled).clicked() {
                    cancel_clicked = true;
                }
            });
        });
        if cancel_clicked {
            job.cancel.store(true, Ordering::SeqCst);
        }
        if !matches!(phase, Phase::Writing | Phase::Verifying) {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
    }

    fn outcome_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette.clone();
        let mut again = false;
        let Some(outcome) = &self.outcome else { return };
        widgets::centered_column(ui, 520.0, |ui| match outcome {
            Outcome::Done { report, image_name, drive } => {
                ui.vertical_centered(|ui| {
                    widgets::status_badge(ui, &p, true);
                    ui.add_space(14.0);
                    ui.label(RichText::new("Flash complete").size(22.0).color(p.text).family(theme::semibold()));
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{image_name} → {}", drive.name)).size(13.0).color(p.muted));
                    ui.add_space(14.0);
                    let verified = if report.verify_secs.is_some() {
                        format!("{} written and verified. Every byte matches.", ingot_core::human_bytes(report.image_bytes))
                    } else {
                        format!("{} written.", ingot_core::human_bytes(report.image_bytes))
                    };
                    ui.label(RichText::new(verified).size(14.0).color(p.text));
                    let tail = if report.ejected {
                        "The drive was ejected and is safe to remove.".to_string()
                    } else if let Some(note) = &report.eject_note {
                        format!("{note} Eject it in {FILE_MANAGER} before removing it.")
                    } else if drive.kind == DriveKind::RamDisk {
                        "RAM disk left attached (debug mode).".to_string()
                    } else {
                        "Eject the drive before removing it.".to_string()
                    };
                    ui.label(RichText::new(tail).size(14.0).color(p.text));
                    ui.add_space(10.0);
                    ui.label(RichText::new(stats_line(report)).size(12.0).color(p.faint));
                    ui.add_space(22.0);
                    if widgets::button(ui, &p, "Flash another", ButtonKind::Primary, true).clicked() {
                        again = true;
                    }
                });
            }
            Outcome::Failed { message, cancelled } => {
                ui.vertical_centered(|ui| {
                    widgets::status_badge(ui, &p, false);
                    ui.add_space(14.0);
                    let title = if *cancelled { "Flash cancelled" } else { "Flash failed" };
                    ui.label(RichText::new(title).size(22.0).color(p.text).family(theme::semibold()));
                    ui.add_space(10.0);
                    ui.label(RichText::new(message.as_str()).size(13.5).color(p.text));
                    ui.add_space(22.0);
                    if widgets::button(ui, &p, "Back", ButtonKind::Primary, true).clicked() {
                        again = true;
                    }
                });
            }
        });
        if again {
            self.outcome = None;
        }
    }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

fn drive_kind_text(d: &Drive) -> String {
    let bus = if d.bus.is_empty() || d.kind.is_test_disk() { String::new() } else { format!("{} · ", d.bus) };
    format!("{bus}{} · {}", d.kind.label(), d.id)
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
        Phase::Done => "Done",
    }
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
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

fn stats_line(r: &Report) -> String {
    let w = format!("Write {} · {}", clock(r.write_secs), ingot_core::human_rate(r.image_bytes as f64 / r.write_secs.max(1e-6)));
    match r.verify_secs {
        Some(v) => format!("{w}     Verify {} · {}", clock(v), ingot_core::human_rate(r.image_bytes as f64 / v.max(1e-6))),
        None => w,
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
        let (drives, loaded, list_error) = self.sync_drives();
        self.run_tour(&ctx);
        let hovering = self.handle_drops(&ctx);
        if self.job.is_none() && self.outcome.is_none() && self.modal == Modal::None {
            let open = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O));
            if open {
                self.choose_image();
            }
        }

        let p = self.palette.clone();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 28, right: 28, top: 18, bottom: 16 }))
            .show(ui, |ui| {
                self.header(ui);
                ui.add_space(10.0);
                if self.job.is_some() {
                    self.flashing_screen(ui);
                } else if self.outcome.is_some() {
                    self.outcome_screen(ui);
                } else {
                    self.setup_screen(ui, &drives, loaded, list_error.as_deref());
                }
            });

        match self.modal {
            Modal::PickDrive => self.pick_drive_modal(&ctx, &drives, loaded),
            Modal::WindowsOptions => self.windows_modal(&ctx),
            Modal::Confirm => self.confirm_modal(&ctx),
            Modal::None => {}
        }
        if hovering {
            widgets::drop_overlay(&ctx, &p);
        }
    }
}

fn main() -> eframe::Result {
    let t0 = Instant::now();
    let probe = std::env::var_os("INGOT_STARTUP_PROBE").map(|_| t0);
    let mut debug = std::env::var_os("INGOT_DEBUG").is_some_and(|v| v == "1");
    let mut initial: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        if arg == "--debug" {
            debug = true;
        } else if !arg.to_string_lossy().starts_with("-psn_") && !arg.to_string_lossy().starts_with('-') {
            initial = Some(PathBuf::from(arg));
        }
    }
    let policy = Policy { allow_ram_disks: debug };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Ingot")
            .with_inner_size([780.0, 450.0])
            .with_min_inner_size([700.0, 420.0])
            .with_drag_and_drop(true),
        centered: true,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native("Ingot", options, Box::new(move |cc| Ok(Box::new(App::new(cc, policy, probe, initial)))))
}
