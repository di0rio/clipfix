//! The black and white look from docs/INTERFACE.md, and the few painted widgets the views share.
use eframe::egui::*;
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0a);
pub const SURFACE: Color32 = Color32::from_rgb(0x1c, 0x1c, 0x1c);
pub const LINE: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
pub const LINE_HOVER: Color32 = Color32::from_rgb(0x3d, 0x3d, 0x3d);
pub const TEXT: Color32 = Color32::from_rgb(0xed, 0xed, 0xed);
pub const DIM: Color32 = Color32::from_rgb(0x8f, 0x8f, 0x8f);
const HATCH: Color32 = Color32::from_rgb(0x5a, 0x5a, 0x5a);
pub const RADIUS: f32 = 4.0;

pub fn sans(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// System fonts, as the brief asks; egui's own fonts stay as the fallback.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let regular = fonts.families[&FontFamily::Proportional].clone();
    fonts
        .families
        .insert(FontFamily::Name("bold".into()), regular);
    let wanted: [(&str, FontFamily, &[&str]); 3] = [
        (
            "ui",
            FontFamily::Proportional,
            &[
                "C:/Windows/Fonts/segoeui.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ],
        ),
        (
            "ui-bold",
            FontFamily::Name("bold".into()),
            &[
                "C:/Windows/Fonts/seguisb.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            ],
        ),
        (
            "ui-mono",
            FontFamily::Monospace,
            &[
                "C:/Windows/Fonts/consola.ttf",
                "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            ],
        ),
    ];
    for (name, family, paths) in wanted {
        if let Some(bytes) = paths.iter().find_map(|p| std::fs::read(p).ok()) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    fonts
}

pub fn install(ctx: &Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.interaction.selectable_labels = false;
        s.spacing.item_spacing = vec2(8.0, 8.0);
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.override_text_color = Some(TEXT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        s.text_styles.insert(TextStyle::Body, sans(13.0));
    });
}

pub fn label(ui: &mut Ui, text: impl Into<String>, font: FontId, color: Color32) -> Response {
    ui.label(RichText::new(text).font(font).color(color))
}

/// One line, cut with "…" when it does not fit; the full text shows on hover.
pub fn ellipsis(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    ui.add(Label::new(RichText::new(text).font(font).color(color)).truncate())
}

fn named(r: &Response, enabled: bool, name: &str) {
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
}

pub fn focus_ring(ui: &Ui, r: &Response) {
    if r.has_focus() {
        let ring = r.rect.expand(2.0);
        ui.painter()
            .rect_stroke(ring, RADIUS, Stroke::new(2.0, TEXT), StrokeKind::Outside);
    }
}

pub fn button(ui: &mut Ui, text: &str, primary: bool, enabled: bool) -> Response {
    let font = if primary { bold(13.0) } else { sans(13.0) };
    let galley = ui
        .painter()
        .layout_no_wrap(text.into(), font, Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 28.0, 32.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, r) = ui.allocate_exact_size(size, sense);
    named(&r, enabled, text);
    let hover = enabled && r.hovered();
    let (fill, border, color) = match (primary, hover) {
        (true, false) => (TEXT, TEXT, BG),
        (true, true) => (Color32::WHITE, TEXT, BG),
        (false, false) => (BG, LINE_HOVER, TEXT),
        (false, true) => (SURFACE, LINE_HOVER, TEXT),
    };
    let mut p = ui.painter().clone();
    if !enabled {
        p.multiply_opacity(0.4);
    }
    p.rect(
        rect,
        RADIUS,
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    p.galley(rect.center() - galley.size() / 2.0, galley, color);
    focus_ring(ui, &r);
    r
}

pub fn link(ui: &mut Ui, text: &str, font: FontId) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.into(), font, Color32::PLACEHOLDER);
    let (rect, r) = ui.allocate_exact_size(galley.size(), Sense::click());
    named(&r, true, text);
    let color = if r.hovered() { DIM } else { TEXT };
    ui.painter().galley(rect.min, galley, color);
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, color));
    focus_ring(ui, &r);
    r.on_hover_cursor(CursorIcon::PointingHand)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Play,
    Pause,
    Full,
}

pub fn icon_button(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    named(&r, true, name);
    if r.hovered() {
        ui.painter().rect_filled(rect, RADIUS, SURFACE);
    }
    let p = ui.painter();
    let at = |x: f32, y: f32| rect.center() + vec2(x - 7.0, y - 7.0);
    match icon {
        Icon::Play => {
            let points = vec![at(3.5, 2.0), at(11.5, 7.0), at(3.5, 12.0)];
            p.add(Shape::convex_polygon(points, TEXT, Stroke::NONE));
        }
        Icon::Pause => {
            p.rect_filled(Rect::from_min_max(at(3.0, 2.0), at(6.0, 12.0)), 0.0, TEXT);
            p.rect_filled(Rect::from_min_max(at(8.0, 2.0), at(11.0, 12.0)), 0.0, TEXT);
        }
        Icon::Full => {
            let s = Stroke::new(1.5, TEXT);
            for (cx, cy, dx, dy) in [
                (1.5, 1.5, 3.5, 3.5),
                (12.5, 1.5, -3.5, 3.5),
                (12.5, 12.5, -3.5, -3.5),
                (1.5, 12.5, 3.5, -3.5),
            ] {
                p.line(vec![at(cx + dx, cy), at(cx, cy), at(cx, cy + dy)], s);
            }
        }
    }
    focus_ring(ui, &r);
    r
}

/// White bar with the damaged share, from the left, hatched. `lost` is a 0..1 fraction.
pub fn damage_bar(ui: &Ui, rect: Rect, id: Id, lost: f32) {
    let lost = ui.ctx().animate_value_with_time(id, lost, 0.25);
    let p = ui.painter();
    p.rect_filled(rect, 2.0, TEXT);
    if lost <= 0.0 {
        return;
    }
    let bad = Rect::from_min_size(rect.min, vec2(rect.width() * lost, rect.height()));
    p.rect_filled(bad, 2.0, BG);
    let p = p.with_clip_rect(bad.intersect(p.clip_rect()));
    let (h, w) = (rect.height(), 3.0 * std::f32::consts::SQRT_2);
    let mut x = rect.left() - h;
    while x < bad.right() {
        let points = vec![
            pos2(x + h, rect.top()),
            pos2(x + h + w, rect.top()),
            pos2(x + w, rect.bottom()),
            pos2(x, rect.bottom()),
        ];
        p.add(Shape::convex_polygon(points, HATCH, Stroke::NONE));
        x += 2.0 * w;
    }
}

/// The "C deslocado" symbol: two arcs, the lower one shifted (same geometry as brand/logo).
pub fn logo(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let k = size / 256.0;
    for (cx, cy, to) in [(127.6, 119.0, 315.0_f32), (153.6, 137.0, 45.0)] {
        let points = (0..=24)
            .map(|i| {
                let a = (180.0 + (to - 180.0) * i as f32 / 24.0).to_radians();
                rect.min + vec2(cx + 64.0 * a.cos(), cy + 64.0 * a.sin()) * k
            })
            .collect();
        ui.painter().line(points, Stroke::new(44.0 * k, TEXT));
    }
}
