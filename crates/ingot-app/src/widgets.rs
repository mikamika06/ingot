use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, Response, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use ingot_core::Drive;

use crate::theme::{Palette, semibold};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Image,
    Drive,
    Flash,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Outline,
    Danger,
}

pub fn logo(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(20.0, 18.0), Sense::hover());
    let c = rect.center();
    let top = [pos2(c.x - 5.5, c.y - 5.0), pos2(c.x + 5.5, c.y - 5.0)];
    let bottom = [pos2(c.x + 9.0, c.y + 5.0), pos2(c.x - 9.0, c.y + 5.0)];
    ui.painter().add(Shape::convex_polygon(vec![top[0], top[1], bottom[0], bottom[1]], p.accent, Stroke::NONE));
    ui.painter().line_segment([pos2(c.x - 3.5, c.y - 2.0), pos2(c.x + 3.5, c.y - 2.0)], Stroke::new(1.2, p.on_accent));
}

pub fn pill(ui: &mut Ui, p: &Palette, text: &str, color: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::new(11.0, semibold()), color);
    let size = galley.size() + vec2(14.0, 6.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(rect, CornerRadius::same(255), p.card, Stroke::new(1.0, color), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
}

pub fn connector(painter: &egui::Painter, a: Pos2, b: Pos2, p: &Palette) {
    let y = a.y;
    let x0 = a.x + 8.0;
    let x1 = b.x - 8.0;
    if x1 <= x0 {
        return;
    }
    let stroke = Stroke::new(1.5, p.border_strong);
    painter.line_segment([pos2(x0, y), pos2(x1, y)], stroke);
    painter.line_segment([pos2(x1 - 5.0, y - 4.5), pos2(x1, y)], stroke);
    painter.line_segment([pos2(x1 - 5.0, y + 4.5), pos2(x1, y)], stroke);
}

pub fn card(ui: &mut Ui, rect: Rect, p: &Palette, done: bool, add: impl FnOnce(&mut Ui)) {
    let stroke = if done { Stroke::new(1.5, p.accent) } else { Stroke::new(1.0, p.border) };
    ui.painter().rect(rect, CornerRadius::same(14), p.card, stroke, StrokeKind::Inside);
    let inner = rect.shrink2(vec2(18.0, 16.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Center)), |ui| {
        ui.set_clip_rect(inner.expand(4.0));
        add(ui);
    });
}

pub fn step_title(ui: &mut Ui, p: &Palette, n: u8, title: &str, done: bool) {
    let galley = ui.painter().layout_no_wrap(title.to_string(), FontId::new(14.0, semibold()), p.text);
    let badge = 20.0;
    let gap = 8.0;
    let width = badge + gap + galley.size().x;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), badge), Sense::hover());
    let left = rect.center().x - width / 2.0;
    let center = pos2(left + badge / 2.0, rect.center().y);
    let painter = ui.painter();
    if done {
        painter.circle_filled(center, badge / 2.0, p.accent);
        let s = Stroke::new(1.8, p.on_accent);
        painter.line_segment([center + vec2(-4.5, 0.2), center + vec2(-1.3, 3.4)], s);
        painter.line_segment([center + vec2(-1.3, 3.4), center + vec2(4.8, -3.6)], s);
    } else {
        painter.circle_stroke(center, badge / 2.0 - 0.75, Stroke::new(1.5, p.border_strong));
        painter.text(center, Align2::CENTER_CENTER, n.to_string(), FontId::new(11.5, semibold()), p.muted);
    }
    painter.galley(pos2(left + badge + gap, rect.center().y - galley.size().y / 2.0), galley, p.text);
}

pub fn big_icon(ui: &mut Ui, p: &Palette, icon: Icon, active: bool) {
    ui.add_space(14.0);
    let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
    let color = if active { p.accent } else { p.faint };
    draw_icon(ui.painter(), rect.center(), 56.0, icon, color);
    ui.add_space(12.0);
}

pub fn draw_icon(painter: &egui::Painter, c: Pos2, s: f32, icon: Icon, color: Color32) {
    let stroke = Stroke::new((s / 26.0).max(1.4), color);
    let at = |x: f32, y: f32| pos2(c.x + x * s, c.y + y * s);
    match icon {
        Icon::Image => {
            let (l, r, t, b, f) = (-0.30, 0.30, -0.40, 0.40, 0.16);
            painter.add(Shape::closed_line(vec![at(l, t), at(r - f, t), at(r, t + f), at(r, b), at(l, b)], stroke));
            painter.add(Shape::line(vec![at(r - f, t), at(r - f, t + f), at(r, t + f)], stroke));
            painter.circle_stroke(at(0.0, 0.12), 0.15 * s, stroke);
            painter.circle_filled(at(0.0, 0.12), 0.035 * s, color);
        }
        Icon::Drive => {
            let body = Rect::from_min_max(at(-0.21, -0.12), at(0.21, 0.44));
            painter.rect_stroke(body, CornerRadius::same((0.07 * s) as u8), stroke, StrokeKind::Middle);
            let plug = Rect::from_min_max(at(-0.13, -0.40), at(0.13, -0.12));
            painter.rect_stroke(plug, CornerRadius::same(2), stroke, StrokeKind::Middle);
            for x in [-0.055, 0.055] {
                let pin = Rect::from_center_size(at(x, -0.29), vec2(0.045 * s, 0.07 * s));
                painter.rect_filled(pin, CornerRadius::ZERO, color);
            }
            painter.circle_filled(at(0.0, 0.30), 0.035 * s, color);
        }
        Icon::Flash => {
            let pts = vec![at(0.10, -0.44), at(-0.24, 0.06), at(-0.02, 0.06), at(-0.10, 0.44), at(0.24, -0.06), at(0.02, -0.06)];
            painter.add(Shape::closed_line(pts, stroke));
        }
    }
}

pub fn primary_line(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(15.0).color(p.text).family(semibold())).truncate());
}

pub fn secondary_line(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(p.muted)).truncate());
}

pub fn error_text(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(p.bad)).wrap());
}

pub fn bottom(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::bottom_up(Align::Center), add);
}

pub fn button(ui: &mut Ui, p: &Palette, label: &str, kind: ButtonKind, enabled: bool) -> Response {
    let font = FontId::new(13.5, semibold());
    let (fill, hover_fill, text_color, stroke) = match (kind, enabled) {
        (_, false) => (p.disabled_fill, p.disabled_fill, p.disabled_text, Stroke::NONE),
        (ButtonKind::Primary, true) => (p.accent, p.accent_hover, p.on_accent, Stroke::NONE),
        (ButtonKind::Danger, true) => (p.bad, p.bad_hover, p.on_accent, Stroke::NONE),
        (ButtonKind::Outline, true) => (p.card, p.hover, p.text, Stroke::new(1.0, p.border_strong)),
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, text_color);
    let min_w = if kind == ButtonKind::Primary { 128.0 } else { 96.0 };
    let size = vec2((galley.size().x + 32.0).max(min_w), 34.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let mut f = if hovered { hover_fill } else { fill };
    if pressed {
        f = f.gamma_multiply(0.92);
    }
    ui.painter().rect(rect, CornerRadius::same(9), f, stroke, StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text_color);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

pub fn modal_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::same(24))
        .shadow(egui::Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(60) })
}

pub fn empty_drives(ui: &mut Ui, p: &Palette, loaded: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
    ui.painter().rect(rect, CornerRadius::same(12), p.bg, Stroke::new(1.0, p.border), StrokeKind::Inside);
    draw_icon(ui.painter(), rect.center() - vec2(0.0, 30.0), 44.0, Icon::Drive, p.faint);
    let title = if loaded { "No USB stick or SD card found" } else { "Looking for drives…" };
    ui.painter().text(rect.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, title, FontId::new(14.0, semibold()), p.text);
    ui.painter().text(
        rect.center() + vec2(0.0, 38.0),
        Align2::CENTER_CENTER,
        "Plug one in and it appears here. Internal disks are never listed.",
        FontId::proportional(12.0),
        p.muted,
    );
}

pub fn drive_row(ui: &mut Ui, p: &Palette, d: &Drive, selected: bool, fits: bool) -> Response {
    let height = if d.volumes.is_empty() { 58.0 } else { 74.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, fits, selected, &d.name));
    let hovered = response.hovered() && fits;
    let (fill, stroke) = if selected {
        (p.accent_soft, Stroke::new(1.5, p.accent))
    } else if hovered {
        (p.hover, Stroke::new(1.0, p.border_strong))
    } else {
        (p.card, Stroke::new(1.0, p.border))
    };
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(10), fill, stroke, StrokeKind::Inside);
    let icon_color = if !fits { p.faint } else if selected { p.accent } else { p.muted };
    draw_icon(painter, pos2(rect.left() + 28.0, rect.top() + 29.0), 34.0, Icon::Drive, icon_color);
    let text_x = rect.left() + 52.0;
    let name_color = if fits { p.text } else { p.faint };
    painter.text(pos2(text_x, rect.top() + 12.0), Align2::LEFT_TOP, &d.name, FontId::new(14.0, semibold()), name_color);
    let mut detail = format!("{} · {}", ingot_core::human_bytes(d.size), crate::drive_kind_text(d));
    if !fits {
        detail = format!("Too small for this image · {detail}");
    }
    painter.text(pos2(text_x, rect.top() + 33.0), Align2::LEFT_TOP, detail, FontId::proportional(12.0), if fits { p.muted } else { p.bad });
    if !d.volumes.is_empty() {
        let names: Vec<&str> = d.volumes.iter().map(|v| v.rsplit('/').next().unwrap_or(v)).collect();
        painter.text(
            pos2(text_x, rect.top() + 51.0),
            Align2::LEFT_TOP,
            format!("Volumes: {}", names.join(", ")),
            FontId::proportional(11.5),
            p.faint,
        );
    }
    let radio = pos2(rect.right() - 24.0, rect.center().y);
    if selected {
        painter.circle_filled(radio, 8.0, p.accent);
        painter.circle_filled(radio, 3.2, p.on_accent);
    } else {
        painter.circle_stroke(radio, 7.5, Stroke::new(1.5, if fits { p.border_strong } else { p.border }));
    }
    if d.large {
        let galley = painter.layout_no_wrap("Large drive".into(), FontId::new(10.5, semibold()), p.warn);
        let r = Rect::from_min_size(pos2(radio.x - 22.0 - galley.size().x - 12.0, rect.top() + 11.0), galley.size() + vec2(12.0, 4.0));
        painter.rect(r, CornerRadius::same(255), Color32::TRANSPARENT, Stroke::new(1.0, p.warn), StrokeKind::Inside);
        painter.galley(r.center() - galley.size() / 2.0, galley, p.warn);
    }
    if fits { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

pub fn centered_column(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let avail = ui.available_rect_before_wrap();
    let w = width.min(avail.width());
    let top = avail.top() + (avail.height() * 0.16).max(12.0);
    let rect = Rect::from_min_max(pos2(avail.center().x - w / 2.0, top), pos2(avail.center().x + w / 2.0, avail.bottom()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)), add);
}

pub fn progress_bar(ui: &mut Ui, p: &Palette, fraction: Option<f32>, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(5), p.track);
    match fraction {
        Some(f) => {
            let f = f.clamp(0.0, 1.0);
            if f > 0.0 {
                let w = (rect.width() * f).max(10.0);
                painter.rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), CornerRadius::same(5), color);
            }
        }
        None => {
            let t = ui.input(|i| i.time) as f32;
            let seg = rect.width() * 0.28;
            let phase = (t * 0.9).fract();
            let x = rect.left() - seg + phase * (rect.width() + seg);
            let r = Rect::from_min_max(pos2(x.max(rect.left()), rect.top()), pos2((x + seg).min(rect.right()), rect.bottom()));
            if r.width() > 0.0 {
                painter.rect_filled(r, CornerRadius::same(5), color);
            }
        }
    }
}

pub fn status_badge(ui: &mut Ui, p: &Palette, ok: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
    let c = rect.center();
    let (soft, strong) = if ok { (p.good_soft, p.good) } else { (p.bad_soft, p.bad) };
    let painter = ui.painter();
    painter.circle_filled(c, 32.0, soft);
    painter.circle_filled(c, 22.0, strong);
    let s = Stroke::new(3.0, p.on_accent);
    if ok {
        painter.line_segment([c + vec2(-9.0, 0.5), c + vec2(-2.5, 7.0)], s);
        painter.line_segment([c + vec2(-2.5, 7.0), c + vec2(10.0, -6.5)], s);
    } else {
        painter.line_segment([c + vec2(-7.5, -7.5), c + vec2(7.5, 7.5)], s);
        painter.line_segment([c + vec2(7.5, -7.5), c + vec2(-7.5, 7.5)], s);
    }
}

pub fn drop_overlay(ctx: &egui::Context, p: &Palette) {
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-overlay")));
    painter.rect_filled(screen, CornerRadius::ZERO, p.bg.gamma_multiply(0.94));
    let inner = screen.shrink(18.0);
    painter.rect_stroke(inner, CornerRadius::same(18), Stroke::new(2.0, p.accent), StrokeKind::Inside);
    draw_icon(&painter, inner.center() - vec2(0.0, 26.0), 64.0, Icon::Image, p.accent);
    painter.text(inner.center() + vec2(0.0, 30.0), Align2::CENTER_CENTER, "Drop to use this image", FontId::new(17.0, semibold()), p.text);
}

pub fn check_row(ui: &mut Ui, p: &Palette, on: &mut bool, label: &str, detail: Option<&str>, enabled: bool) -> Response {
    let height = if detail.is_some() { 42.0 } else { 26.0 };
    let (rect, mut response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, *on, label));
    if enabled && response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter_at(rect.expand(2.0));
    let b = Rect::from_min_size(pos2(rect.left() + 1.0, rect.top() + 3.0), vec2(18.0, 18.0));
    if *on && enabled {
        painter.rect_filled(b, CornerRadius::same(5), p.accent);
        let s = Stroke::new(2.0, p.on_accent);
        let c = b.center();
        painter.line_segment([c + vec2(-4.5, 0.2), c + vec2(-1.3, 3.4)], s);
        painter.line_segment([c + vec2(-1.3, 3.4), c + vec2(4.8, -3.6)], s);
    } else {
        let edge = if !enabled { p.border } else if response.hovered() { p.accent } else { p.border_strong };
        painter.rect_filled(b, CornerRadius::same(5), p.card);
        painter.rect_stroke(b, CornerRadius::same(5), Stroke::new(1.5, edge), StrokeKind::Inside);
    }
    let x = b.right() + 10.0;
    let text_color = if enabled { p.text } else { p.disabled_text };
    painter.text(pos2(x, rect.top() + 3.0), Align2::LEFT_TOP, label, FontId::proportional(13.5), text_color);
    if let Some(d) = detail {
        painter.text(pos2(x, rect.top() + 22.0), Align2::LEFT_TOP, d, FontId::proportional(11.5), p.muted);
    }
    response
}
