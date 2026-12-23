use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle, Theme, vec2};

#[derive(Clone)]
pub struct Palette {
    pub bg: Color32,
    pub footer: Color32,
    pub card: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    pub good: Color32,
    pub bad: Color32,
    pub bad_hover: Color32,
    pub bad_soft: Color32,
    pub warn: Color32,
    pub track: Color32,
    pub hover: Color32,
    pub disabled_fill: Color32,
    pub disabled_text: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

impl Palette {
    pub fn for_mode(dark: bool) -> Palette {
        if dark {
            Palette {
                bg: rgb(23, 23, 22),
                footer: rgb(29, 29, 28),
                card: rgb(33, 33, 32),
                border: rgb(52, 52, 50),
                border_strong: rgb(72, 72, 69),
                text: rgb(240, 240, 236),
                muted: rgb(164, 164, 158),
                faint: rgb(118, 118, 113),
                accent: rgb(240, 106, 42),
                accent_hover: rgb(255, 125, 64),
                accent_soft: rgb(58, 38, 27),
                on_accent: rgb(255, 255, 255),
                good: rgb(60, 196, 124),
                bad: rgb(240, 82, 72),
                bad_hover: rgb(255, 101, 91),
                bad_soft: rgb(62, 31, 29),
                warn: rgb(245, 165, 36),
                track: rgb(48, 48, 46),
                hover: rgb(42, 42, 41),
                disabled_fill: rgb(46, 46, 44),
                disabled_text: rgb(110, 110, 105),
            }
        } else {
            Palette {
                bg: rgb(245, 245, 243),
                footer: rgb(237, 237, 234),
                card: rgb(255, 255, 255),
                border: rgb(226, 226, 222),
                border_strong: rgb(204, 204, 199),
                text: rgb(28, 28, 26),
                muted: rgb(104, 104, 99),
                faint: rgb(150, 150, 144),
                accent: rgb(217, 72, 15),
                accent_hover: rgb(194, 60, 10),
                accent_soft: rgb(253, 238, 228),
                on_accent: rgb(255, 255, 255),
                good: rgb(30, 142, 78),
                bad: rgb(208, 49, 45),
                bad_hover: rgb(184, 38, 34),
                bad_soft: rgb(252, 232, 231),
                warn: rgb(180, 83, 9),
                track: rgb(234, 234, 230),
                hover: rgb(244, 244, 241),
                disabled_fill: rgb(236, 236, 232),
                disabled_text: rgb(160, 160, 154),
            }
        }
    }
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

#[cfg(target_os = "linux")]
const LINUX_FONTS: [(&str, Option<&str>); 16] = [
    ("/usr/share/fonts/rsms-inter-vf-fonts/InterVariable.ttf", None),
    ("/usr/share/fonts/inter/InterVariable.ttf", None),
    ("/usr/share/fonts/truetype/inter/InterVariable.ttf", None),
    ("/usr/share/fonts/opentype/inter/Inter-Regular.otf", Some("/usr/share/fonts/opentype/inter/Inter-SemiBold.otf")),
    ("/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf", None),
    ("/usr/share/fonts/abattis-cantarell-vf-fonts/Cantarell-VF.otf", None),
    ("/usr/share/fonts/cantarell/Cantarell-VF.otf", None),
    (
        "/usr/share/fonts/opentype/cantarell/Cantarell-Regular.otf",
        Some("/usr/share/fonts/opentype/cantarell/Cantarell-Bold.otf"),
    ),
    ("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf", Some("/usr/share/fonts/truetype/noto/NotoSans-SemiBold.ttf")),
    ("/usr/share/fonts/noto/NotoSans-Regular.ttf", Some("/usr/share/fonts/noto/NotoSans-SemiBold.ttf")),
    ("/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf", None),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", Some("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf")),
    ("/usr/share/fonts/TTF/DejaVuSans.ttf", Some("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf")),
    ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", Some("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf")),
    ("/usr/share/fonts/dejavu/DejaVuSans.ttf", Some("/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf")),
    ("/usr/share/fonts/truetype/freefont/FreeSans.ttf", Some("/usr/share/fonts/truetype/freefont/FreeSansBold.ttf")),
];

fn system_font() -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    #[cfg(target_os = "linux")]
    for (regular, semibold) in LINUX_FONTS {
        if let Ok(bytes) = std::fs::read(regular) {
            return Some((bytes, semibold.and_then(|p| std::fs::read(p).ok())));
        }
    }
    std::fs::read("/System/Library/Fonts/SFNS.ttf").ok().map(|b| (b, None))
}

pub fn install_fonts(ctx: &egui::Context) {
    install_fonts_from(ctx, system_font());
}

pub fn install_fonts_from(ctx: &egui::Context, font: Option<(Vec<u8>, Option<Vec<u8>>)>) {
    let mut fonts = FontDefinitions::default();
    let mut semibold_chain: Vec<String> = Vec::new();
    if let Some((bytes, semibold_bytes)) = font {
        let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes);
        let regular = FontData::from_blob(blob.clone(), 0);
        let semi = match semibold_bytes {
            Some(b) => FontData::from_blob(Arc::new(b), 0),
            None => {
                let tweak = egui::FontTweak {
                    coords: egui::epaint::text::VariationCoords::new([("wght", 590.0)]),
                    ..Default::default()
                };
                FontData::from_blob(blob, 0).tweak(tweak)
            }
        };
        fonts.font_data.insert("sf".into(), Arc::new(regular));
        fonts.font_data.insert("sf-semibold".into(), Arc::new(semi));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "sf".into());
        semibold_chain.push("sf-semibold".into());
    }
    semibold_chain.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(semibold(), semibold_chain);
    ctx.set_fonts(fonts);
}

pub fn install_style(ctx: &egui::Context) {
    for theme in [Theme::Light, Theme::Dark] {
        let p = Palette::for_mode(theme == Theme::Dark);
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = vec2(8.0, 6.0);
            style.spacing.button_padding = vec2(14.0, 7.0);
            style.spacing.interact_size.y = 30.0;
            style.interaction.selectable_labels = false;
            style.text_styles.insert(TextStyle::Body, FontId::proportional(13.5));
            style.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
            style.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
            style.text_styles.insert(TextStyle::Heading, FontId::new(18.0, semibold()));
            let v = &mut style.visuals;
            v.panel_fill = p.bg;
            v.window_fill = p.card;
            v.extreme_bg_color = p.card;
            v.override_text_color = None;
            v.selection.bg_fill = p.accent_soft;
            v.selection.stroke.color = p.accent;
            v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: egui::Color32::from_black_alpha(if theme == Theme::Dark { 90 } else { 34 }) };
            v.menu_corner_radius = egui::CornerRadius::same(9);
            v.window_stroke = egui::Stroke::new(1.0, p.border);
            v.text_cursor.stroke.color = p.accent;
            for (w, stroke, fill) in [
                (&mut v.widgets.noninteractive, p.border, p.card),
                (&mut v.widgets.inactive, p.border_strong, p.card),
                (&mut v.widgets.hovered, p.accent, p.card),
                (&mut v.widgets.active, p.accent, p.hover),
                (&mut v.widgets.open, p.accent, p.card),
            ] {
                w.bg_stroke = egui::Stroke::new(1.0, stroke);
                w.weak_bg_fill = fill;
                w.bg_fill = fill;
                w.corner_radius = egui::CornerRadius::same(7);
                w.expansion = 0.0;
            }
            v.widgets.noninteractive.bg_stroke.color = p.border;
            v.widgets.inactive.fg_stroke.color = p.text;
            v.widgets.hovered.fg_stroke.color = p.text;
            v.widgets.active.fg_stroke.color = p.text;
            v.widgets.open.fg_stroke.color = p.text;
            v.widgets.noninteractive.fg_stroke.color = p.text;
            v.slider_trailing_fill = true;
            v.disabled_alpha = 0.55;
        });
    }
}
