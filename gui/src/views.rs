//! The screens. They read the app and push actions; nothing here changes a clip.
use crate::app::{day_label, local, Act, App, Clip, Filter, Status, View, FLASH};
use crate::backend;
use crate::player::Player;
use crate::theme::*;
use eframe::egui::*;
use std::time::{Duration, Instant};

const GAP: f32 = 16.0;
const CARD_MIN: f32 = 220.0;
const PAD: f32 = 8.0;

// ---------- formatting ----------

pub fn secs(s: f64) -> String {
    format!("{s:.1}").replace('.', ",")
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// "0:26,5". Rounds before splitting, so 59.96 is "1:00,0" and never "0:60,0".
fn clock_tenths(s: f64) -> String {
    let t = (s.max(0.0) * 10.0).round() as u64;
    format!("{}:{:02},{}", t / 600, t / 10 % 60, t % 10)
}

// ---------- layout ----------

pub fn show(app: &mut App, ui: &mut Ui) {
    if app.fullscreen {
        return fullscreen(app, ui);
    }
    let has_library = app.folder.is_some() || !app.clips.is_empty();
    let library = app.view == View::Library && has_library;
    let line = Stroke::new(1.0, LINE);

    let side = Panel::left("side")
        .exact_size(220.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(BG)
                .inner_margin(Margin::symmetric(12, 16)),
        )
        .show(ui, |ui| sidebar(app, ui));
    let edge = side.response.rect;
    ui.painter().vline(edge.right(), edge.y_range(), line);

    if library {
        let detail_panel = Panel::right("detail")
            .exact_size(320.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(BG))
            .show(ui, |ui| {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    Frame::new().inner_margin(20).show(ui, |ui| detail(app, ui));
                });
            });
        let edge = detail_panel.response.rect;
        ui.painter().vline(edge.left(), edge.y_range(), line);
    }

    let status = Panel::bottom("status")
        .exact_size(34.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(16, 3)))
        .show(ui, |ui| status_bar(app, ui));
    let edge = status.response.rect;
    ui.painter().hline(edge.x_range(), edge.top(), line);

    if !app.ffmpeg {
        Panel::top("banner")
            .resizable(false)
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin::symmetric(24, 10)))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    label(ui, "O ffmpeg não foi encontrado. Ele é necessário para cortar e tocar os clips; escanear funciona sem ele.", sans(13.0), TEXT);
                    if link(ui, "Como instalar", sans(13.0)).clicked() {
                        app.acts.push(Act::FfmpegHelp);
                    }
                });
            });
    }

    CentralPanel::default()
        .frame(Frame::new().fill(BG))
        .show(ui, |ui| match app.view {
            View::Settings => settings(app, ui),
            View::Library if has_library => library_view(app, ui),
            View::Library => first_run(app, ui),
        });

    if ui.input(|i| !i.raw.hovered_files.is_empty()) {
        drop_overlay(ui);
    }
}

fn drop_overlay(ui: &Ui) {
    let screen = ui.ctx().viewport_rect();
    let p = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Foreground, Id::unique("drop")));
    p.rect_filled(screen, 0.0, BG.gamma_multiply(0.92));
    dashed(&p, screen.shrink(12.0), Stroke::new(2.0, TEXT));
    let text = "Solte os clips para escanear";
    p.text(
        screen.center(),
        Align2::CENTER_CENTER,
        text,
        sans(18.0),
        TEXT,
    );
}

fn dashed(p: &Painter, r: Rect, stroke: Stroke) {
    let path = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    p.extend(Shape::dashed_line(&path, stroke, 5.0, 4.0));
}

// ---------- sidebar ----------

fn nav_item(ui: &mut Ui, text: &str, active: bool, state: Option<bool>) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 33.0), Sense::click());
    r.widget_info(|| match state {
        Some(on) => WidgetInfo::selected(Role::Switch, true, on, text),
        None => WidgetInfo::selected(Role::Button, true, active, text),
    });
    let lit = active || r.hovered();
    let p = ui.painter();
    if lit {
        p.rect_filled(rect, RADIUS, SURFACE);
    }
    let inner = rect.shrink2(vec2(8.0, 0.0));
    let color = if lit { TEXT } else { DIM };
    p.text(
        inner.left_center(),
        Align2::LEFT_CENTER,
        text,
        sans(13.0),
        color,
    );
    if let Some(on) = state {
        let (text, color) = if on { ("on", TEXT) } else { ("off", DIM) };
        p.text(
            inner.right_center(),
            Align2::RIGHT_CENTER,
            text,
            mono(12.0),
            color,
        );
    }
    focus_ring(ui, &r);
    r
}

fn sidebar(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        logo(ui, 22.0);
        label(ui, "clipfix", bold(15.0), TEXT);
    });
    ui.add_space(12.0);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        if nav_item(ui, "Biblioteca", app.view == View::Library, None).clicked() {
            app.acts.push(Act::Show(View::Library));
        }
        if nav_item(ui, "Auto-fix", false, Some(app.autofix)).clicked() {
            app.acts.push(Act::ToggleAutofix);
        }
        if nav_item(ui, "Exportados", false, None).clicked() {
            app.acts.push(Act::OpenExported);
        }
        if nav_item(ui, "Ajustes", app.view == View::Settings, None).clicked() {
            app.acts.push(Act::Show(View::Settings));
        }
    });
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let text = "Restaurar os segundos corrompidos em vez de só cortar.";
        label(ui, text, sans(12.0), DIM);
        label(ui, "Em pesquisa", mono(12.0), DIM);
        ui.add_space(8.0);
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, LINE);
    });
}

// ---------- status bar ----------

fn status_bar(app: &mut App, ui: &mut Ui) {
    if app
        .toast
        .as_ref()
        .is_some_and(|t| Instant::now() >= t.until)
    {
        app.toast = None;
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if let Some(toast) = &mut app.toast {
            let mut chosen = None;
            let r = Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0, LINE_HOVER))
                .corner_radius(RADIUS)
                .inner_margin(Margin::symmetric(10, 3))
                .show(ui, |ui| {
                    for (name, act) in toast.actions.iter().rev() {
                        if link(ui, name, mono(12.0)).clicked() {
                            chosen = Some(act.clone());
                        }
                        label(ui, "·", mono(12.0), DIM);
                    }
                    ellipsis(ui, &toast.text, mono(12.0), TEXT);
                });
            // Stays while the pointer is on it.
            if r.response.contains_pointer() {
                toast.until = toast.until.max(Instant::now() + Duration::from_secs(2));
            }
            ui.ctx()
                .request_repaint_after(toast.until.saturating_duration_since(Instant::now()));
            if let Some(act) = chosen {
                app.toast = None;
                app.acts.push(act);
            }
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let text = match &app.folder {
                Some(folder) if app.autofix => format!(
                    "auto-fix on · vigiando {} · {} na fila",
                    folder.display(),
                    app.queue()
                ),
                _ => "auto-fix off".into(),
            };
            ellipsis(ui, &text, mono(12.0), DIM);
        });
    });
}

// ---------- first run and settings ----------

fn first_run(app: &mut App, ui: &mut Ui) {
    let area = ui.max_rect();
    let size = vec2(560.0_f32.min(area.width() - 64.0), 230.0);
    let rect = Rect::from_center_size(area.center(), size);
    dashed(ui.painter(), rect, Stroke::new(1.0, LINE_HOVER));
    let inner = rect.shrink2(vec2(32.0, 56.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            label(ui, "Solte clips aqui ou escolha a pasta", bold(20.0), TEXT);
            let text = "Arquivos .mp4, .mov e .m4v. O original nunca é alterado.";
            label(ui, text, sans(13.0), DIM);
            ui.add_space(8.0);
        });
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - 260.0) / 2.0).max(0.0));
            if button(ui, "Escolher pasta", true, true).clicked() {
                app.acts.push(Act::PickFolder);
            }
            if button(ui, "Adicionar clips", false, true).clicked() {
                app.acts.push(Act::PickFiles);
            }
        });
    });
}

fn settings(app: &App, ui: &mut Ui) {
    let out = match &app.folder {
        Some(folder) => backend::out_dir_in(folder).display().to_string(),
        None => "cortado, ao lado de cada clip".into(),
    };
    Frame::new()
        .inner_margin(Margin::symmetric(24, 20))
        .show(ui, |ui| {
            label(ui, "Ajustes", bold(20.0), TEXT);
            ui.add_space(8.0);
            row(ui, "Pasta de saída", TEXT, &out, DIM);
            row(ui, "Modo", TEXT, "Trim · corta sem recodificar", DIM);
            row(ui, "Original", TEXT, "nunca é alterado", DIM);
        });
}

/// Name on the left, value on the right, a line below.
fn row(ui: &mut Ui, name: &str, name_color: Color32, value: &str, value_color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 37.0), Sense::hover());
    let layout = Layout::left_to_right(Align::Center);
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(layout), |ui| {
        label(ui, name, sans(13.0), name_color);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ellipsis(ui, value, mono(13.0), value_color);
        });
    });
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, LINE));
}

// ---------- library ----------

fn library_view(app: &mut App, ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let head = Frame::new()
        .inner_margin(Margin {
            left: 24,
            right: 24,
            top: 20,
            bottom: 0,
        })
        .show(ui, |ui| library_head(app, ui));
    let edge = head.response.rect;
    let x = ui.max_rect().x_range();
    ui.painter().hline(x, edge.bottom(), Stroke::new(1.0, LINE));

    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        Frame::new()
            .inner_margin(Margin {
                left: 24,
                right: 24,
                top: 8,
                bottom: 24,
            })
            .show(ui, |ui| grid(app, ui));
    });
}

fn library_head(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        label(ui, "Biblioteca", bold(20.0), TEXT);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = match &app.batch {
                Some(b) => format!("Corrigindo {} de {}", b.done, b.total),
                None => "Corrigir tudo".into(),
            };
            if button(ui, &text, true, app.can_cut_all()).clicked() {
                app.acts.push(Act::CutAll);
            }
            if button(ui, "Adicionar", false, true).clicked() {
                app.acts.push(Act::PickFiles);
            }
        });
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let (folder, change) = match &app.folder {
            Some(f) => (f.display().to_string(), "Trocar pasta"),
            None => ("Clips avulsos".into(), "Escolher pasta"),
        };
        let loading = app.clips.values().filter(|c| c.loading).count();
        // Leaves room for the link and the scan status, which must not be pushed out.
        ui.scope(|ui| {
            ui.set_max_width((ui.available_width() - 280.0).max(80.0));
            ellipsis(ui, &folder, mono(12.0), DIM);
        });
        if link(ui, change, sans(12.0)).clicked() {
            app.acts.push(Act::PickFolder);
        }
        if loading > 0 {
            let total = app.clips.len();
            let text = format!("Escaneando {} de {total}", total - loading);
            label(ui, text, mono(12.0), DIM);
        }
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 20.0;
        for (filter, name) in [
            (Filter::All, "Todos"),
            (Filter::Corrupt, "Corrompidos"),
            (Filter::Fixed, "Corrigidos"),
            (Filter::Clean, "Limpos"),
        ] {
            if tab(ui, name, app.count(filter), app.filter == filter).clicked() {
                app.acts.push(Act::Filter(filter));
            }
        }
    });
}

fn tab(ui: &mut Ui, name: &str, count: usize, active: bool) -> Response {
    let p = ui.painter().clone();
    let name_text = p.layout_no_wrap(name.into(), sans(13.0), Color32::PLACEHOLDER);
    let count_text = p.layout_no_wrap(count.to_string(), mono(11.0), DIM);
    let size = vec2(name_text.size().x + 6.0 + count_text.size().x, 35.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, name));
    let color = if active || r.hovered() { TEXT } else { DIM };
    let y = |h: f32| rect.center().y - h / 2.0;
    let count_x = rect.right() - count_text.size().x;
    p.galley(pos2(rect.left(), y(name_text.size().y)), name_text, color);
    p.galley(pos2(count_x, y(count_text.size().y)), count_text, DIM);
    if active {
        let line = Stroke::new(2.0, TEXT);
        p.hline(rect.x_range(), rect.bottom() - 1.0, line);
    }
    focus_ring(ui, &r);
    r
}

fn grid(app: &mut App, ui: &mut Ui) {
    let width = ui.available_width();
    let columns = (((width + GAP) / (CARD_MIN + GAP)) as usize).max(1);
    let card_width = (width - GAP * (columns - 1) as f32) / columns as f32;
    let mut acts = Vec::new();
    let (clips, loading) = app.visible();

    let scanned = app.clips.values().any(|c| !c.loading);
    let scanning = app.clips.values().any(|c| c.loading);
    if scanned && !scanning && app.count(Filter::Corrupt) + app.count(Filter::Fixed) == 0 {
        let place = match &app.folder {
            Some(f) => format!(" em {}", f.display()),
            None => String::new(),
        };
        ui.add_space(16.0);
        Frame::new()
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(RADIUS)
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let text = format!("Nenhum clip corrompido{place}.");
                label(ui, text, sans(13.0), DIM);
            });
    }

    if clips.is_empty() && loading == 0 && !(scanning && app.filter != Filter::All) {
        ui.add_space(64.0);
        ui.vertical_centered(|ui| {
            if app.filter == Filter::All {
                let place = match &app.folder {
                    Some(f) => f.display().to_string(),
                    None => "esta lista".into(),
                };
                label(ui, format!("Nenhum clip em {place}"), sans(13.0), DIM);
            } else {
                label(ui, "Nenhum clip aqui", sans(13.0), DIM);
                ui.add_space(12.0);
                if button(ui, "Limpar filtro", false, true).clicked() {
                    acts.push(Act::Filter(Filter::All));
                }
            }
        });
    }

    let now = chrono::Local::now();
    for day in clips
        .chunk_by(|a, b| local(a.info.modified).date_naive() == local(b.info.modified).date_naive())
    {
        ui.add_space(20.0);
        label(ui, day_label(day[0].info.modified, now), sans(12.0), DIM);
        ui.add_space(10.0);
        for (i, cards) in day.chunks(columns).enumerate() {
            if i > 0 {
                ui.add_space(GAP);
            }
            card_row(app, ui, cards, card_width, &mut acts);
        }
    }

    if loading > 0 {
        ui.add_space(20.0);
        // Drawing a pulse only needs a few frames per second.
        ui.ctx().request_repaint_after(Duration::from_millis(50));
        let t = ui.input(|i| i.time);
        let pulse = 0.75 + 0.25 * (t * std::f64::consts::PI / 1.2).cos() as f32;
        for start in (0..loading).step_by(columns) {
            let height = card_height(card_width, 0.0);
            let size = vec2(width, height + GAP);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            for i in 0..columns.min(loading - start) {
                let left = rect.left() + i as f32 * (card_width + GAP);
                let card = Rect::from_min_size(pos2(left, rect.top()), vec2(card_width, height));
                skeleton(ui, card, pulse);
            }
        }
    }

    app.columns = columns;
    app.reveal = false;
    app.acts.extend(acts);
}

fn thumb_height(card_width: f32) -> f32 {
    (card_width - 2.0 * PAD) * 9.0 / 16.0
}

fn card_height(card_width: f32, error: f32) -> f32 {
    let error = if error > 0.0 { error + 14.0 } else { 0.0 };
    PAD + thumb_height(card_width) + 8.0 + 6.0 + 8.0 + 34.0 + error + PAD
}

fn skeleton(ui: &Ui, rect: Rect, pulse: f32) {
    let p = ui.painter();
    p.rect_stroke(rect, RADIUS, Stroke::new(1.0, LINE), StrokeKind::Inside);
    let fill = SURFACE.gamma_multiply(pulse);
    let inner = rect.shrink(PAD);
    let block = |y: f32, w: f32, h: f32| {
        p.rect_filled(
            Rect::from_min_size(inner.min + vec2(0.0, y), vec2(w, h)),
            2.0,
            fill,
        );
    };
    let thumb = thumb_height(rect.width());
    block(0.0, inner.width(), thumb);
    block(thumb + 8.0, inner.width(), 6.0);
    block(thumb + 25.0, inner.width(), 10.0);
    block(thumb + 41.0, inner.width() * 0.55, 10.0);
}

fn card_row(app: &App, ui: &mut Ui, clips: &[&Clip], width: f32, acts: &mut Vec<Act>) {
    let inner = width - 2.0 * PAD;
    let errors: Vec<_> = clips
        .iter()
        .map(|c| {
            c.error()
                .map(|e| ui.painter().layout(e.into(), sans(11.0), TEXT, inner))
        })
        .collect();
    let tallest = errors
        .iter()
        .flatten()
        .map(|g| g.size().y)
        .fold(0.0, f32::max);
    let size = vec2(ui.available_width(), card_height(width, tallest));
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let reveal = |c: &&Clip| app.reveal && app.selected.as_ref() == Some(&c.info.path);
    if clips.iter().any(reveal) {
        ui.scroll_to_rect(row.expand(GAP), None);
    }
    if !ui.is_rect_visible(row) {
        return;
    }
    for (i, (clip, error)) in clips.iter().zip(errors).enumerate() {
        let left = row.left() + i as f32 * (width + GAP);
        let rect = Rect::from_min_size(pos2(left, row.top()), vec2(width, row.height()));
        card(app, ui, clip, rect, error, acts);
    }
}

fn card(
    app: &App,
    ui: &mut Ui,
    c: &Clip,
    rect: Rect,
    error: Option<std::sync::Arc<Galley>>,
    acts: &mut Vec<Act>,
) {
    let id = Id::unique(("card", &c.info.path));
    let path = &c.info.path;
    // Not focusable: the arrow keys move the selection, and Enter and Space act on it.
    let r = ui.interact(rect, id, Sense::CLICK);
    let selected = app.selected.as_ref() == Some(path);
    r.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, selected, c.name.as_str()));
    if r.clicked() {
        acts.push(Act::Select(path.clone()));
    }
    let hovered = ui.rect_contains_pointer(rect);

    let mut border = match (selected, hovered) {
        (true, _) => TEXT,
        (_, true) => LINE_HOVER,
        _ => LINE,
    };
    if let Some(at) = c.flash.filter(|at| at.elapsed() < FLASH) {
        let t = at.elapsed().as_secs_f32() / FLASH.as_secs_f32();
        border = TEXT.lerp_to_gamma(border, ((t - 0.4) / 0.6).max(0.0));
        ui.ctx().request_repaint();
    }
    let p = ui.painter().clone();
    p.rect_stroke(rect, RADIUS, Stroke::new(1.0, border), StrokeKind::Inside);

    let inner = rect.shrink(PAD);
    let size = vec2(inner.width(), thumb_height(rect.width()));
    let thumb = Rect::from_min_size(inner.min, size);
    picture(&p, thumb, c.thumb.as_ref());
    badge(&p, thumb.min + vec2(6.0, 6.0), c);

    if hovered && c.cuttable() {
        let size = vec2(50.0, 20.0);
        let chip = Rect::from_min_size(thumb.right_top() + vec2(-size.x - 6.0, 6.0), size);
        let r = ui.interact(chip, id.with("cut"), Sense::CLICK);
        r.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Cortar"));
        let (fill, color) = if r.hovered() { (TEXT, BG) } else { (BG, TEXT) };
        p.rect(chip, 3.0, fill, Stroke::new(1.0, TEXT), StrokeKind::Inside);
        let center = chip.center();
        p.text(center, Align2::CENTER_CENTER, "Cortar", sans(11.0), color);
        if r.clicked() {
            acts.push(Act::Cut(path.clone()));
        }
    }

    let bar = Rect::from_min_size(
        pos2(inner.left(), thumb.bottom() + 8.0),
        vec2(inner.width(), 6.0),
    );
    damage_bar(ui, bar, id.with("bar"), c.damage());

    let mut job = text::LayoutJob::simple_singleline(c.name.clone(), mono(12.0), TEXT);
    job.wrap = text::TextWrapping::truncate_at_width(inner.width());
    p.galley(
        pos2(inner.left(), bar.bottom() + 8.0),
        p.layout_job(job),
        TEXT,
    );
    let sub = format!(
        "{} · {} · {}",
        clock(c.info.duration),
        local(c.info.modified).format("%H:%M"),
        c.info.codec.to_uppercase()
    );
    let at = pos2(inner.left(), bar.bottom() + 26.0);
    p.text(at, Align2::LEFT_TOP, sub, mono(11.0), DIM);
    if let Some(error) = error {
        let y = bar.bottom() + 8.0 + 34.0 + 7.0;
        p.hline(inner.x_range(), y, Stroke::new(1.0, LINE));
        p.galley(pos2(inner.left(), y + 6.0), error, TEXT);
    }
    r.on_hover_text(&c.name);
}

/// The image filling the box (cropped, never stretched), or a note when there is none.
fn picture(p: &Painter, rect: Rect, texture: Option<&TextureHandle>) {
    p.rect_filled(rect, 2.0, SURFACE);
    let Some(t) = texture else {
        let center = rect.center();
        p.text(center, Align2::CENTER_CENTER, "sem prévia", sans(11.0), DIM);
        return;
    };
    let (image, boxed) = (t.aspect_ratio(), rect.aspect_ratio());
    let crop = vec2((boxed / image).min(1.0), (image / boxed).min(1.0));
    let uv = Rect::from_center_size(pos2(0.5, 0.5), crop);
    p.image(t.id(), rect, uv, Color32::WHITE);
}

fn badge(p: &Painter, at: Pos2, c: &Clip) {
    let (text, filled) = match c.status() {
        Status::Corrupt => (format!("−{} s", secs(c.info.lost)), true),
        Status::Cutting => ("Cortando".into(), true),
        Status::Fixed => ("Corrigido".into(), false),
        Status::Clean => ("Limpo".into(), false),
        Status::Error => ("Erro".into(), false),
        Status::Unsupported => ("Sem suporte".into(), false),
        Status::Loading => return,
    };
    let (fill, border, color) = if filled {
        (TEXT, TEXT, BG)
    } else {
        (BG, LINE_HOVER, DIM)
    };
    let galley = p.layout_no_wrap(text, mono(11.0), color);
    let rect = Rect::from_min_size(at, vec2(galley.size().x + 14.0, 20.0));
    p.rect(
        rect,
        3.0,
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    p.galley(rect.center() - galley.size() / 2.0, galley, color);
}

// ---------- detail ----------

fn detail(app: &mut App, ui: &mut Ui) {
    let mut acts = Vec::new();
    let Some(c) = app.selected_clip().filter(|c| !c.loading) else {
        let text = "Selecione um clip para ver o detalhe.";
        label(ui, text, sans(13.0), DIM);
        return;
    };
    let status = c.status();
    let path = &c.info.path;
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.add(Label::new(RichText::new(&c.name).font(mono(12.0)).color(TEXT)).wrap());
    ui.add_space(8.0);

    if let Some(p) = &app.player {
        let width = ui.available_width();
        let (rect, r) = ui.allocate_exact_size(vec2(width, width * 9.0 / 16.0), Sense::CLICK);
        picture(ui.painter(), rect, p.texture.as_ref().or(c.thumb.as_ref()));
        if p.failed {
            let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 24.0), rect.max);
            ui.painter().rect_filled(bar, 0.0, BG.gamma_multiply(0.8));
            let text = "Não consegui tocar este clip";
            ui.painter()
                .text(bar.center(), Align2::CENTER_CENTER, text, sans(11.0), TEXT);
        }
        if r.clicked() {
            acts.push(Act::TogglePlay);
        }
        let lost = if app.show_cut { 0.0 } else { c.damage() };
        controls(ui, p, lost, false, &mut acts);
        ui.horizontal(|ui| {
            let text = match c.info.trim_start.filter(|_| c.info.bad_count > 0) {
                Some(t) => format!("corte em {}", clock_tenths(t)),
                None if c.info.bad_count > 0 => "sem quadro limpo".into(),
                None => "sem dano".into(),
            };
            label(ui, text, mono(11.0), DIM);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                label(ui, clock_tenths(c.info.duration), mono(11.0), DIM);
            });
        });
    }
    ui.add_space(8.0);
    segmented(ui, app.show_cut, status == Status::Fixed, &mut acts);
    ui.add_space(4.0);

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let lost = if c.info.lost > 0.0 {
            format!("−{} s", secs(c.info.lost))
        } else {
            "0 s".into()
        };
        row(ui, "Perdido", DIM, &lost, TEXT);
        let left = clock_tenths(c.info.duration - c.info.lost);
        row(ui, "Sobra", DIM, &left, TEXT);
        let bad = format!("{} de {}", c.info.bad_count, c.info.total);
        row(ui, "Frames ruins", DIM, &bad, TEXT);
        row(ui, "Codec", DIM, &c.info.codec.to_uppercase(), TEXT);
    });
    ui.add_space(8.0);

    let (text, act) = match status {
        Status::Cutting => ("Cortando…", None),
        Status::Fixed => ("Abrir cortado", Some(Act::OpenOutput(path.clone()))),
        Status::Corrupt if c.cuttable() => {
            ("Cortar trecho estragado", Some(Act::Cut(path.clone())))
        }
        Status::Corrupt => ("Sem quadro limpo pra cortar", None),
        Status::Clean => ("Nada pra cortar", None),
        _ => ("Indisponível", None),
    };
    if main_button(ui, text, act.is_some(), c.cutting).clicked() {
        acts.extend(act);
    }
    if let Some(error) = c.error() {
        label(ui, error, sans(12.0), DIM);
    }
    let note = "O original fica intacto. Saída na pasta cortado.";
    label(ui, note, sans(12.0), DIM);
    app.acts.extend(acts);
}

/// Play, time, full screen, and the damage bar that doubles as the seek bar.
fn controls(ui: &mut Ui, p: &Player, lost: f32, full: bool, acts: &mut Vec<Act>) {
    ui.horizontal(|ui| {
        let (icon, name) = if p.playing {
            (Icon::Pause, "Pausar")
        } else {
            (Icon::Play, "Reproduzir")
        };
        if icon_button(ui, icon, name).clicked() {
            acts.push(Act::TogglePlay);
        }
        let text = format!("{} / {}", clock(p.position()), clock(p.duration));
        label(ui, text, mono(11.0), DIM);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let name = if full {
                "Sair da tela cheia"
            } else {
                "Tela cheia"
            };
            if icon_button(ui, Icon::Full, name).clicked() {
                acts.push(Act::Fullscreen(!full));
            }
        });
    });
    let sense = Sense::CLICK | Sense::DRAG;
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), sense);
    let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), 12.0));
    damage_bar(ui, bar, Id::unique("detail-bar").with(&p.path), lost);
    let at = if p.duration > 0.0 {
        (p.position() / p.duration) as f32
    } else {
        0.0
    };
    let head = Rect::from_center_size(
        pos2(rect.left() + at * rect.width(), rect.center().y),
        vec2(2.0, 18.0),
    );
    ui.painter().rect_filled(head.expand(1.0), 1.0, TEXT);
    ui.painter().rect_filled(head, 1.0, BG);
    // Only when the pointer moved: a held button would otherwise restart the decoder every frame.
    let moved = r.dragged() && r.drag_delta().x != 0.0;
    if r.clicked() || moved || r.drag_started() {
        if let Some(pos) = r.interact_pointer_pos() {
            let share = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            acts.push(Act::Seek(share as f64 * p.duration));
        }
    }
    r.on_hover_cursor(CursorIcon::PointingHand);
}

fn segmented(ui: &mut Ui, cut: bool, has_cut: bool, acts: &mut Vec<Act>) {
    let size = vec2(ui.available_width(), 32.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let (left, right) = rect.split_left_right_at_fraction(0.5);
    for (side, value, name) in [(left, false, "Original"), (right, true, "Cortado")] {
        let enabled = !value || has_cut;
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let r = ui.interact(side, Id::unique(("segment", name)), sense);
        let active = cut == value;
        r.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, active, name));
        let mut p = ui.painter().clone();
        if active {
            p.rect_filled(side, RADIUS, SURFACE);
        }
        if !enabled {
            p.multiply_opacity(0.4);
        }
        let lit = active || (enabled && r.hovered());
        let color = if lit { TEXT } else { DIM };
        let center = side.center();
        p.text(center, Align2::CENTER_CENTER, name, sans(12.0), color);
        focus_ring(ui, &r);
        if r.clicked() {
            acts.push(Act::ShowCut(value));
        }
    }
    let line = Stroke::new(1.0, LINE);
    let p = ui.painter();
    p.rect_stroke(rect, RADIUS, line, StrokeKind::Inside);
    p.vline(rect.center().x, rect.y_range(), line);
}

/// The one filled button of the panel. While cutting it turns into a progress bar.
fn main_button(ui: &mut Ui, text: &str, enabled: bool, since: Option<Instant>) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), sense);
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let mut p = ui.painter().clone();
    let border = Stroke::new(1.0, TEXT);
    let put = |p: &Painter, color| {
        let center = rect.center();
        p.text(center, Align2::CENTER_CENTER, text, bold(13.0), color);
    };
    if let Some(since) = since {
        // ffmpeg reports no progress on a stream copy: this fills fast, then waits near the end.
        let t = since.elapsed().as_secs_f32();
        let share = 0.9 * (1.0 - (-2.0 * t).exp());
        let (full, rest) = rect.split_left_right_at_fraction(share);
        p.rect(rect, RADIUS, BG, border, StrokeKind::Inside);
        p.rect_filled(full, RADIUS, TEXT);
        // Dark text over the filled part, light over the rest.
        put(&p.with_clip_rect(full.intersect(p.clip_rect())), BG);
        put(&p.with_clip_rect(rest.intersect(p.clip_rect())), TEXT);
        ui.ctx().request_repaint();
        return r;
    }
    if !enabled {
        p.multiply_opacity(0.4);
    }
    let fill = if enabled && r.hovered() {
        Color32::WHITE
    } else {
        TEXT
    };
    p.rect(rect, RADIUS, fill, border, StrokeKind::Inside);
    put(&p, BG);
    focus_ring(ui, &r);
    r
}

fn fullscreen(app: &mut App, ui: &mut Ui) {
    let mut acts = Vec::new();
    CentralPanel::default()
        .frame(Frame::new().fill(BG).inner_margin(24))
        .show(ui, |ui| {
            let (Some(p), Some(c)) = (&app.player, app.selected_clip()) else {
                return;
            };
            let area = vec2(ui.available_width(), ui.available_height() - 72.0);
            let (rect, r) = ui.allocate_exact_size(area, Sense::CLICK);
            if let Some(t) = p.texture.as_ref().or(c.thumb.as_ref()) {
                let k = (rect.width() / t.resolution_vec2().x)
                    .min(rect.height() / t.resolution_vec2().y);
                let fit = Rect::from_center_size(rect.center(), t.resolution_vec2() * k);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(t.id(), fit, uv, Color32::WHITE);
            }
            if r.clicked() {
                acts.push(Act::TogglePlay);
            }
            let lost = if app.show_cut { 0.0 } else { c.damage() };
            controls(ui, p, lost, true, &mut acts);
        });
    app.acts.extend(acts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(secs(25.84), "25,8");
        assert_eq!(clock(100.9), "1:40");
        assert_eq!(clock_tenths(26.5), "0:26,5");
        assert_eq!(clock_tenths(59.96), "1:00,0");
    }
}
