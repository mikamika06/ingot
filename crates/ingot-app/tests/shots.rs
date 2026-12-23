use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::Harness;
use ingot_app::{App, Demo, Modal};

struct Setup {
    out: PathBuf,
    image: Option<PathBuf>,
    target: Option<PathBuf>,
    theme: egui::Theme,
    scale: f32,
}

fn setup() -> Option<Setup> {
    let out = PathBuf::from(std::env::var_os("INGOT_SHOTS_DIR")?);
    std::fs::create_dir_all(&out).ok()?;
    let theme = if std::env::var("INGOT_SHOT_THEME").as_deref() == Ok("dark") { egui::Theme::Dark } else { egui::Theme::Light };
    let scale = std::env::var("INGOT_SHOT_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.0);
    Some(Setup {
        out,
        image: std::env::var_os("INGOT_SHOT_IMAGE").map(PathBuf::from),
        target: std::env::var_os("INGOT_SHOT_TARGET").map(PathBuf::from),
        theme,
        scale,
    })
}

fn drive_size() -> u64 {
    std::env::var("INGOT_SHOT_DRIVE_BYTES").ok().and_then(|s| s.parse().ok()).unwrap_or(32_017_047_552)
}

fn harness(s: &Setup, image: Option<PathBuf>, target: Option<PathBuf>) -> Harness<'static, App> {
    let id = std::env::var("INGOT_SHOT_DRIVE_ID").unwrap_or_else(|_| if cfg!(target_os = "macos") { "disk4" } else { "sdb" }.into());
    let drives = vec![ingot_core::testing::demo_drive(&id, "USB Flash Disk", "USB", drive_size())];
    let mut h = Harness::builder()
        .with_size(egui::vec2(560.0, 760.0))
        .with_pixels_per_point(s.scale)
        .with_theme(s.theme)
        .with_max_steps(400)
        .build_eframe(move |cc| {
            let app = App::demo(cc, Demo { drives, target, image, access: None });
            if let Some(font) = std::env::var_os("INGOT_SHOT_FONT").and_then(|p| std::fs::read(p).ok()) {
                ingot_app::theme::install_fonts_from(&cc.egui_ctx, Some((font, None)));
            }
            app
        });
    h.run_ok();
    h
}

fn save(h: &mut Harness<'_, App>, s: &Setup, name: &str) {
    h.run_ok();
    let img = h.render().expect("render");
    let theme = if s.theme == egui::Theme::Dark { "dark" } else { "light" };
    let path = s.out.join(format!("{name}-{theme}.png"));
    img.save(&path).expect("save");
    println!("shot {}", path.display());
}

#[test]
fn shots() {
    let Some(s) = setup() else { return };
    let which = std::env::var("INGOT_SHOTS").unwrap_or_else(|_| "main".into());
    for name in which.split(',') {
        match name {
            "empty" => {
                let mut h = harness(&s, None, None);
                save(&mut h, &s, "empty");
            }
            "main" => {
                let mut h = harness(&s, s.image.clone(), None);
                save(&mut h, &s, "main");
            }
            "persistence" => {
                let mut h = harness(&s, s.image.clone(), None);
                h.state_mut().set_persistence_gib(8);
                save(&mut h, &s, "persistence");
            }
            "nonbootable" => {
                let mut h = harness(&s, None, None);
                h.state_mut().set_non_bootable(true);
                save(&mut h, &s, "nonbootable");
            }
            "options" => {
                let mut h = harness(&s, s.image.clone(), None);
                demo_choices(h.state_mut());
                h.state_mut().start_pressed();
                save(&mut h, &s, "options");
            }
            "confirm" => {
                let mut h = harness(&s, s.image.clone(), None);
                demo_choices(h.state_mut());
                h.state_mut().start_pressed();
                h.state_mut().modal = Modal::Confirm;
                save(&mut h, &s, "confirm");
            }
            "download" => {
                let mut h = harness(&s, None, None);
                h.state_mut().modal = Modal::Download;
                for _ in 0..40 {
                    h.run_ok();
                    std::thread::sleep(Duration::from_millis(250));
                }
                save(&mut h, &s, "download");
            }
            "log" => {
                let mut h = harness(&s, s.image.clone(), None);
                h.state_mut().modal = Modal::Log;
                save(&mut h, &s, "log");
            }
            "flash" => flash(&s),
            other => panic!("unknown shot {other}"),
        }
    }
}

fn demo_choices(app: &mut App) {
    app.win.bypass = true;
    app.win.no_online = true;
    app.win.local = true;
    app.win.account = "Sam".into();
    app.win.privacy = true;
    app.win.bitlocker = true;
}

fn flash(s: &Setup) {
    let target = s.target.clone().expect("INGOT_SHOT_TARGET");
    let every = std::env::var("INGOT_SHOT_EVERY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000u64);
    let frames = s.out.join("frames");
    std::fs::create_dir_all(&frames).expect("frames dir");
    let mut h = harness(s, s.image.clone(), Some(target));
    demo_choices(h.state_mut());
    let ctx = h.ctx.clone();
    h.state_mut().confirm_and_start(&ctx);
    let t0 = Instant::now();
    let mut n = 0u32;
    let mut next = Duration::ZERO;
    loop {
        h.step();
        let elapsed = t0.elapsed();
        if elapsed >= next {
            let img = h.render().expect("render");
            img.save(frames.join(format!("f{:07}.png", elapsed.as_millis()))).expect("frame");
            n += 1;
            next = elapsed + Duration::from_millis(every);
        }
        if h.state().finished() {
            break;
        }
        if elapsed > Duration::from_secs(1800) {
            panic!("flash took too long");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    for _ in 0..3 {
        h.step();
    }
    save(&mut h, s, "done");
    println!("frames {n} in {:.1}s", t0.elapsed().as_secs_f64());
}
