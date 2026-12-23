use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

use crate::theme::{Palette, semibold};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Outline,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Log,
    Info,
    Download,
    Image,
}

pub const FIELD_H: f32 = 30.0;

pub fn section(ui: &mut Ui, p: &Palette, title: &str) {
    let font = FontId::new(19.0, semibold());
    let galley = ui.painter().layout_no_wrap(title.to_string(), font, p.text);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), galley.size().y + 4.0), Sense::hover());
    let y = rect.center().y + 1.0;
    ui.painter().galley(pos2(rect.left(), rect.center().y - galley.size().y / 2.0), galley.clone(), p.text);
    let x0 = rect.left() + galley.size().x + 14.0;
    if x0 < rect.right() {
        ui.painter().line_segment([pos2(x0, y), pos2(rect.right(), y)], Stroke::new(1.0, p.border_strong));
    }
}

pub fn field_label(ui: &mut Ui, p: &Palette, text: &str) -> egui::Id {
    ui.label(RichText::new(text).size(12.5).color(p.muted)).id
}

pub fn chevron(ui: &Ui, rect: Rect, visuals: &egui::style::WidgetVisuals, open: bool) {
    let c = rect.center();
    let w = 4.2;
    let h = 2.4;
    let stroke = Stroke::new(1.4, visuals.fg_stroke.color.gamma_multiply(0.8));
    let pts = if open {
        vec![pos2(c.x - w, c.y + h), pos2(c.x, c.y - h), pos2(c.x + w, c.y + h)]
    } else {
        vec![pos2(c.x - w, c.y - h), pos2(c.x, c.y + h), pos2(c.x + w, c.y - h)]
    };
    ui.painter().add(Shape::line(pts, stroke));
}

pub fn fit_middle(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    let measure = |s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x;
    if measure(text) <= width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let keep_tail = text.rfind('.').map(|i| text[i..].chars().count() + 8).unwrap_or(10).min(chars.len() / 2);
    let mut head = chars.len().saturating_sub(keep_tail);
    while head > 1 {
        head -= 1;
        let candidate: String = chars[..head].iter().chain(['…'].iter()).chain(chars[chars.len() - keep_tail..].iter()).collect();
        if measure(&candidate) <= width {
            return candidate;
        }
    }
    let mut tail = keep_tail;
    while tail > 1 {
        tail -= 1;
        let candidate: String = ['…'].iter().chain(chars[chars.len() - tail..].iter()).collect();
        if measure(&candidate) <= width {
            return candidate;
        }
    }
    "…".into()
}

pub fn button(ui: &mut Ui, p: &Palette, label: &str, kind: ButtonKind, enabled: bool) -> Response {
    sized_button(ui, p, label, kind, enabled, if kind == ButtonKind::Primary { 116.0 } else { 96.0 })
}

pub fn sized_button(ui: &mut Ui, p: &Palette, label: &str, kind: ButtonKind, enabled: bool, min_w: f32) -> Response {
    let font = FontId::new(13.5, semibold());
    let (fill, hover_fill, text_color, stroke) = match (kind, enabled) {
        (_, false) => (p.disabled_fill, p.disabled_fill, p.disabled_text, Stroke::NONE),
        (ButtonKind::Primary, true) => (p.accent, p.accent_hover, p.on_accent, Stroke::NONE),
        (ButtonKind::Danger, true) => (p.bad, p.bad_hover, p.on_accent, Stroke::NONE),
        (ButtonKind::Outline, true) => (p.card, p.hover, p.text, Stroke::new(1.0, p.border_strong)),
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, text_color);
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
    ui.painter().rect(rect, CornerRadius::same(8), f, stroke, StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text_color);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

pub fn split_button(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> (Response, Response) {
    let font = FontId::new(13.0, semibold());
    let text_color = if enabled { p.text } else { p.disabled_text };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, text_color);
    let main_w = galley.size().x + 28.0;
    let arrow_w = 26.0;
    let (rect, _) = ui.allocate_exact_size(vec2(main_w + arrow_w, FIELD_H), Sense::hover());
    let main_rect = Rect::from_min_size(rect.min, vec2(main_w, FIELD_H));
    let arrow_rect = Rect::from_min_size(pos2(rect.left() + main_w, rect.top()), vec2(arrow_w, FIELD_H));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let main = ui.interact(main_rect, ui.scope_id().with(("split-main", label)), sense);
    let arrow = ui.interact(arrow_rect, ui.scope_id().with(("split-arrow", label)), sense);
    main.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "More ways to get an image"));
    let painter = ui.painter();
    let fill = if enabled { p.card } else { p.disabled_fill };
    painter.rect(rect, CornerRadius::same(7), fill, Stroke::new(1.0, if enabled { p.border_strong } else { p.border }), StrokeKind::Inside);
    for (r, resp, cr) in [
        (main_rect, &main, CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }),
        (arrow_rect, &arrow, CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 }),
    ] {
        if enabled && resp.hovered() {
            painter.rect_filled(r.shrink(1.0), cr, p.hover);
        }
    }
    painter.line_segment(
        [pos2(arrow_rect.left(), rect.top() + 6.0), pos2(arrow_rect.left(), rect.bottom() - 6.0)],
        Stroke::new(1.0, p.border_strong),
    );
    painter.galley(main_rect.center() - galley.size() / 2.0, galley, text_color);
    let c = arrow_rect.center();
    painter.add(Shape::line(vec![pos2(c.x - 4.0, c.y - 2.0), pos2(c.x, c.y + 2.2), pos2(c.x + 4.0, c.y - 2.0)], Stroke::new(1.4, text_color)));
    let main = if enabled { main.on_hover_cursor(CursorIcon::PointingHand) } else { main };
    let arrow = if enabled { arrow.on_hover_cursor(CursorIcon::PointingHand) } else { arrow };
    (main, arrow)
}

pub fn icon_button(ui: &mut Ui, p: &Palette, glyph: Glyph, tip: &str, active: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let hovered = response.hovered();
    if hovered || active {
        ui.painter().rect_filled(rect, CornerRadius::same(7), if active { p.accent_soft } else { p.hover });
    }
    let color = if active || hovered { p.accent } else { p.muted };
    draw_glyph(ui.painter(), rect.center(), glyph, color);
    response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip)
}

pub fn draw_glyph(painter: &egui::Painter, c: Pos2, glyph: Glyph, color: Color32) {
    let s = Stroke::new(1.5, color);
    match glyph {
        Glyph::Log => {
            let r = Rect::from_center_size(c, vec2(16.0, 15.0));
            painter.rect_stroke(r, CornerRadius::same(2), s, StrokeKind::Middle);
            for i in 0..3 {
                let y = r.top() + 4.5 + i as f32 * 3.2;
                painter.line_segment([pos2(r.left() + 3.5, y), pos2(r.left() + 5.0, y)], s);
                painter.line_segment([pos2(r.left() + 7.0, y), pos2(r.right() - 3.5, y)], s);
            }
        }
        Glyph::Info => {
            painter.circle_stroke(c, 8.0, s);
            painter.circle_filled(c + vec2(0.0, -3.6), 1.1, color);
            painter.line_segment([c + vec2(0.0, -0.8), c + vec2(0.0, 4.4)], Stroke::new(1.7, color));
        }
        Glyph::Download => {
            painter.line_segment([c + vec2(0.0, -7.0), c + vec2(0.0, 3.0)], s);
            painter.add(Shape::line(vec![c + vec2(-4.0, -1.0), c + vec2(0.0, 3.0), c + vec2(4.0, -1.0)], s));
            painter.add(Shape::line(vec![c + vec2(-7.0, 3.0), c + vec2(-7.0, 7.0), c + vec2(7.0, 7.0), c + vec2(7.0, 3.0)], s));
        }
        Glyph::Image => {
            let (l, r, t, b, f) = (c.x - 6.5, c.x + 6.5, c.y - 8.0, c.y + 8.0, 4.0);
            painter.add(Shape::closed_line(vec![pos2(l, t), pos2(r - f, t), pos2(r, t + f), pos2(r, b), pos2(l, b)], s));
            painter.circle_stroke(c + vec2(0.0, 2.0), 3.2, s);
        }
    }
}

pub fn status_bar(ui: &mut Ui, p: &Palette, fraction: Option<f32>, text: &str, color: Color32, busy: bool) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, text));
    let painter = ui.painter();
    let radius = CornerRadius::same(7);
    painter.rect(rect, radius, p.track, Stroke::new(1.0, p.border), StrokeKind::Inside);
    let fill_rect = match fraction {
        Some(f) if f > 0.0 => Some(Rect::from_min_size(rect.min, vec2((rect.width() * f.clamp(0.0, 1.0)).max(8.0), rect.height()))),
        None if busy => {
            let t = ui.input(|i| i.time) as f32;
            let seg = rect.width() * 0.25;
            let x = rect.left() - seg + (t * 0.8).fract() * (rect.width() + seg);
            let r = Rect::from_min_max(pos2(x.max(rect.left()), rect.top()), pos2((x + seg).min(rect.right()), rect.bottom()));
            (r.width() > 0.0).then_some(r)
        }
        _ => None,
    };
    if let Some(fr) = fill_rect {
        painter.rect_filled(fr, radius, color);
    }
    let font = FontId::new(13.0, semibold());
    let galley = painter.layout_no_wrap(text.to_string(), font, p.text);
    let at = rect.center() - galley.size() / 2.0;
    painter.with_clip_rect(rect).galley(at, galley.clone(), p.text);
    if let Some(fr) = fill_rect {
        let on = painter.layout_no_wrap(text.to_string(), FontId::new(13.0, semibold()), p.on_accent);
        painter.with_clip_rect(fr.intersect(rect)).rect_filled(fr, radius, color);
        painter.with_clip_rect(fr.intersect(rect)).galley(at, on, p.on_accent);
    }
}

pub fn modal_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(22))
        .shadow(egui::Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(60) })
}

pub fn error_text(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(p.bad)).wrap());
}

pub fn drop_overlay(ctx: &egui::Context, p: &Palette) {
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-overlay")));
    painter.rect_filled(screen, CornerRadius::ZERO, p.bg.gamma_multiply(0.94));
    let inner = screen.shrink(18.0);
    painter.rect_stroke(inner, CornerRadius::same(16), Stroke::new(2.0, p.accent), StrokeKind::Inside);
    let c = inner.center() - vec2(0.0, 26.0);
    painter.circle_filled(c, 30.0, p.accent_soft);
    draw_glyph(&painter, c, Glyph::Image, p.accent);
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
