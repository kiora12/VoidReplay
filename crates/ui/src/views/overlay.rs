//! Independent, DPI-aware native overlay. Positions are fractions of the usable screen.
use super::{gallery, home};
use crate::{
    Tab, UiCommand, UiState, VoidUi,
    design::{self, Action, Kind, hit, label},
    format_bytes, format_duration_hhmmss, format_duration_mmss,
    icons::icon,
    theme::{self, Colors, LIVE, RED, accent_color, colors},
};
use egui::{
    Align2, Area, Color32 as C, Context, Id, LayerId, Order, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use void_core::{CaptureCommand, Settings};

const NAMES: [&str; 5] = ["Панель оверлея", "Захват", "Звук", "Клипы", "Параметры"];
const GLYPHS: [&str; 5] = ["widgets", "camera", "wave", "film", "activity"];
const HEIGHTS: [f32; 5] = [56., 317., 234., 274., 275.];
const ENTER_SECONDS: f32 = 0.18;
const ROW_DELAY: f32 = 0.024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Widget {
    x: Option<f32>,
    y: Option<f32>,
    hidden: bool,
    locked: bool,
    material: String,
    tone: String,
    scale: f32,
    opacity: f32,
    dim: f32,
    position: String,
}
impl Default for Widget {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            hidden: false,
            locked: false,
            material: "glass".into(),
            tone: "global".into(),
            scale: 100.,
            opacity: 79.,
            dim: 28.,
            position: "top".into(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct OverlayLayout {
    #[serde(rename = "widgetsOnly")]
    widgets_only: bool,
    animate: bool,
    toolbar: Widget,
    capture: Widget,
    audio: Widget,
    clips: Widget,
    quality: Widget,
    #[serde(skip)]
    loaded: bool,
}
impl Default for OverlayLayout {
    fn default() -> Self {
        Self {
            widgets_only: true,
            animate: true,
            toolbar: Widget { opacity: 85., ..Widget::default() },
            capture: Widget::default(),
            audio: Widget::default(),
            clips: Widget::default(),
            quality: Widget::default(),
            loaded: false,
        }
    }
}
impl OverlayLayout {
    fn get(&self, i: usize) -> &Widget {
        match i {
            1 => &self.capture,
            2 => &self.audio,
            3 => &self.clips,
            4 => &self.quality,
            _ => &self.toolbar,
        }
    }
    fn edit(&mut self, i: usize) -> &mut Widget {
        match i {
            1 => &mut self.capture,
            2 => &mut self.audio,
            3 => &mut self.clips,
            4 => &mut self.quality,
            _ => &mut self.toolbar,
        }
    }
    fn from_settings(s: &Settings) -> Self {
        let mut l = Self::default();
        if let Some(layout) = s.other.get("overlayLayout") {
            l.widgets_only =
                layout.get("widgetsOnly").and_then(serde_json::Value::as_bool).unwrap_or(true);
            l.animate = layout.get("animate").and_then(serde_json::Value::as_bool).unwrap_or(true);
            for (i, id) in
                ["toolbar", "capture", "audio", "clips", "quality"].into_iter().enumerate()
            {
                if let Some(value) = layout.get(id)
                    && let Ok(mut item) = serde_json::from_value::<Widget>(value.clone())
                {
                    item.scale = item.scale.clamp(70., 140.);
                    item.opacity = item.opacity.clamp(35., 100.);
                    item.dim = item.dim.clamp(0., 75.);
                    *l.edit(i) = item;
                }
            }
        }
        l.loaded = true;
        l
    }
    fn persist(&self, s: &mut Settings) {
        if let Ok(value) = serde_json::to_value(self) {
            s.other.insert("overlayLayout".into(), value);
        }
    }
}

fn overlay_colors(w: &Widget, s: &Settings) -> Colors {
    let mut c = colors("void", &s.accent);
    c.accent = accent_color(if w.tone == "global" { &s.accent } else { &w.tone });
    c.line = C::from_white_alpha(32);
    c.sub = C::from_rgb(189, 190, 208);
    c
}
fn draw_panel(ui: &Ui, r: Rect, w: &Widget, c: Colors) {
    let a = w.opacity * 0.01;
    let matte = w.material == "matte";
    let base = if matte { C::from_rgb(23, 23, 31) } else { C::from_rgb(15, 15, 25) };
    ui.painter().rect_filled(r.translate(vec2(0., 5.)).expand(2.), 23, C::from_black_alpha(26));
    let from = if matte { base } else { theme::mix(base, c.accent, 0.07) };
    design::glass(ui, r, from.gamma_multiply(a), base.gamma_multiply(a), 22);
    ui.painter().rect_stroke(
        r,
        22,
        Stroke::new(1.2, C::from_white_alpha(if matte { 34 } else { 60 })),
        StrokeKind::Inside,
    );
    if !matte {
        ui.painter().hline(
            r.x_range().shrink(23.),
            r.top() + 1.,
            Stroke::new(1., C::from_white_alpha(36)),
        );
        ui.painter().rect_stroke(
            r.shrink(2.),
            20,
            Stroke::new(1., c.accent.gamma_multiply(0.09)),
            StrokeKind::Inside,
        );
    }
}

fn toolbar(ui: &Ui, app: &mut VoidUi, r: Rect, c: Colors, out: &mut Vec<UiCommand>) {
    design::logo(ui, Rect::from_min_size(r.min + vec2(20., 16.), vec2(26., 23.)), c);
    label(ui, r.left_center() + vec2(54., 0.), Align2::LEFT_CENTER, "VOID", 17., true, c.fg);
    for x in [116., 309., 387.] {
        ui.painter().vline(r.left() + x, r.y_range().shrink(16.), Stroke::new(1., c.line));
    }
    for i in 1..=4 {
        let b = Rect::from_center_size(
            r.left_center() + vec2(149. + (i - 1) as f32 * 44., 0.),
            vec2(38., 38.),
        );
        let show = !app.overlay_layout.get(i).hidden;
        if Action::new("", GLYPHS[i])
            .kind(if show { Kind::Tinted } else { Kind::Ghost })
            .draw(ui, b, c, ("widget", i))
            .on_hover_text(NAMES[i])
            .clicked()
        {
            app.overlay_layout.edit(i).hidden = show;
        }
        if show {
            ui.painter().rect_filled(
                Rect::from_center_size(b.center_bottom() - vec2(0., 3.), vec2(13., 2.)),
                1,
                c.accent,
            );
        }
    }
    label(
        ui,
        r.left_center() + vec2(348., 0.),
        Align2::CENTER_CENTER,
        &chrono::Local::now().format("%H:%M").to_string(),
        16.,
        true,
        c.fg,
    );
    for (i, (g, title)) in [
        ("palette", "Настроить оверлей"),
        ("external", "Открыть панель VOID"),
        ("close", "Закрыть оверлей · Esc"),
    ]
    .iter()
    .enumerate()
    {
        let b = Rect::from_center_size(
            r.left_center() + vec2(419. + i as f32 * 44., 0.),
            vec2(38., 38.),
        );
        if Action::new("", g)
            .kind(Kind::Ghost)
            .draw(ui, b, c, ("tool", i))
            .on_hover_text(*title)
            .clicked()
        {
            match i {
                0 => app.customizer = Some(0),
                1 => {
                    app.tab = Tab::Home;
                    out.push(UiCommand::SetOverlay(false));
                }
                _ => out.push(UiCommand::HideToTray),
            }
        }
    }
}
fn position(w: &Widget, i: usize, frame: Rect, size: Vec2, upper: f32) -> Pos2 {
    let room = (frame.size() - size).max(Vec2::ZERO);
    let default_x = if i >= 3 { room.x } else { 0. };
    let default_y = if i == 2 || i == 4 { upper + 14. } else { 0. };
    // Telegram profiles used points, 0.1.7 used fractional coordinates.
    let coord = |f: Option<f32>, span: f32, d: f32| {
        f.map_or(d, |x| if x > 1. { x } else { x * span }).clamp(0., span)
    };
    frame.min + vec2(coord(w.x, room.x, default_x), coord(w.y, room.y, default_y))
}
fn nav(
    ui: &Ui,
    r: Rect,
    c: Colors,
    title: &str,
    g: &str,
    tab: Tab,
    app: &mut VoidUi,
    out: &mut Vec<UiCommand>,
) {
    let b = Rect::from_min_size(r.left_bottom() + vec2(18., -54.), vec2(r.width() - 36., 36.));
    let resp = hit(ui, b, ("go", title), true);
    ui.painter().rect(
        b,
        10,
        c.accent.gamma_multiply(if resp.hovered() { 0.19 } else { 0.09 }),
        Stroke::new(1., c.accent.gamma_multiply(0.2)),
        StrokeKind::Inside,
    );
    icon(ui.painter(), b.left_center() + vec2(19., 0.), g, 17., c.accent);
    label(ui, b.left_center() + vec2(35., 0.), Align2::LEFT_CENTER, title, 13.5, true, c.accent);
    icon(ui.painter(), b.right_center() - vec2(18., 0.), "right", 16., c.accent);
    if resp.clicked() {
        app.tab = tab;
        out.push(UiCommand::SetOverlay(false));
    }
}
fn content(
    ui: &Ui,
    r: Rect,
    c: Colors,
    i: usize,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let st = &state.status;
    let s = state.live.as_ref().unwrap_or(&state.settings);
    let at = |x, y| r.min + vec2(x, y);
    let span = |y, h| Rect::from_min_size(at(18., y), vec2(336., h));
    let divider =
        |y: f32| ui.painter().hline(span(y, 1.).x_range(), r.top() + y, Stroke::new(1., c.line));
    match i {
        1 => {
            home::source(ui, span(64., 36.), c, app, state, out, true);
            ui.painter().circle_filled(at(22., 123.), 3.6, if st.recording { RED } else { c.sub });
            label(
                ui,
                at(32., 123.),
                Align2::LEFT_CENTER,
                if st.paused { "Пауза" } else { "Запись видео" },
                13.,
                true,
                c.sub,
            );
            label(
                ui,
                at(354., 123.),
                Align2::RIGHT_CENTER,
                &format_duration_hhmmss(st.elapsed),
                18.,
                true,
                c.fg,
            );
            home::record_actions(ui, span(145., 38.), c, state, out);
            divider(196.);
            let resp =
                hit(ui, Rect::from_min_size(at(18., 200.), vec2(124., 36.)), "toggle-replay", true);
            let color = if st.replay || resp.hovered() { c.accent } else { c.fg };
            icon(ui.painter(), at(27., 220.), "replay", 18., color);
            label(ui, at(45., 220.), Align2::LEFT_CENTER, "Повтор", 14., true, color);
            ui.painter().rect_filled(
                Rect::from_center_size(at(116., 220.), vec2(28., 16.)),
                8,
                if st.replay { c.accent } else { C::from_gray(84) },
            );
            ui.painter().circle_filled(
                at(if st.replay { 122. } else { 110. }, 220.),
                5.,
                if st.replay { theme::INK } else { C::WHITE },
            );
            if resp.clicked() {
                out.push(UiCommand::Capture(CaptureCommand::Replay));
            }
            label(
                ui,
                at(354., 220.),
                Align2::RIGHT_CENTER,
                &format!(
                    "{} / {}",
                    format_duration_mmss(st.seconds),
                    format_duration_mmss(s.before as f64)
                ),
                13.,
                true,
                c.sub,
            );
            let track = span(243., 4.);
            ui.painter().rect_filled(track, 2, c.line);
            let ratio = (st.seconds / s.before.max(1) as f64).clamp(0., 1.) as f32;
            if ratio > 0. {
                ui.painter().rect_filled(
                    Rect::from_min_size(track.min, vec2(track.width() * ratio, 4.)),
                    2,
                    c.accent,
                );
            }
            home::clip_action(ui, span(260., 38.), c, state, out);
        }
        2 => {
            for (n, (g, name, on)) in [
                (
                    "wave",
                    if s.audio == "system" { "Звук Windows" } else { "Звук игры" },
                    s.audio != "off",
                ),
                ("mic", "Микрофон", s.audio != "off" && !s.mic.is_empty()),
                ("chat", "Чат", s.audio == "game" && s.chat != 0),
            ]
            .iter()
            .enumerate()
            {
                let y = 78. + n as f32 * 37.;
                icon(ui.painter(), at(27., y), g, 18., if *on { c.accent } else { c.sub });
                label(
                    ui,
                    at(44., y),
                    Align2::LEFT_CENTER,
                    name,
                    13.,
                    true,
                    if *on { c.fg } else { c.sub },
                );
                let level = st.peaks[n].clamp(0, 100) as f32 / 100.;
                design::meter(
                    ui,
                    Rect::from_min_size(at(151., y - 3.), vec2(149., 6.)),
                    if *on { level } else { 0. },
                    26,
                    if level > 0.9 { RED } else { LIVE },
                    c.line,
                );
                label(
                    ui,
                    at(354., y),
                    Align2::RIGHT_CENTER,
                    &if *on { format!("{}%", s.volumes[n]) } else { "Выкл.".to_owned() },
                    12.,
                    true,
                    c.sub,
                );
            }
            nav(ui, r, c, "Микшер и устройства", "mix", Tab::Audio, app, out);
        }
        3 => {
            if state.clips.is_empty() {
                icon(ui.painter(), at(186., 105.), "gallery", 30., c.accent);
                label(
                    ui,
                    at(186., 142.),
                    Align2::CENTER_CENTER,
                    "Сохранённых клипов пока нет",
                    14.,
                    true,
                    c.sub,
                );
                label(
                    ui,
                    at(186., 168.),
                    Align2::CENTER_CENTER,
                    &format!("Включите повтор и нажмите {}", s.keys[0]),
                    13.,
                    false,
                    c.sub,
                );
            }
            for (n, clip) in state.clips.iter().take(3).enumerate() {
                let item = span(63. + 50. * n as f32, 42.);
                let resp = hit(ui, item, ("recent", n), true);
                let thumb = Rect::from_min_size(item.min, vec2(72., 42.));
                design::glass(ui, thumb, [c.accent, LIVE, RED][n], C::from_rgb(26, 30, 50), 10);
                ui.painter().circle_filled(thumb.center(), 12., C::from_black_alpha(125));
                icon(ui.painter(), thumb.center(), "play", 13., c.fg);
                let mut title = item;
                title.min.x += 86.;
                title.max.x -= 50.;
                design::clipped(
                    ui,
                    title.translate(vec2(0., -10.)),
                    if clip.game.is_empty() {
                        &clip.name
                    } else {
                        clip.game.trim_end_matches(".exe")
                    },
                    14.,
                    true,
                    if resp.hovered() { c.accent } else { c.fg },
                );
                design::clipped(
                    ui,
                    title.translate(vec2(0., 10.)),
                    &clip.date.replace('T', " ").chars().take(16).collect::<String>(),
                    12.,
                    false,
                    c.sub,
                );
                label(
                    ui,
                    item.right_center(),
                    Align2::RIGHT_CENTER,
                    &format_duration_mmss(clip.duration),
                    12.,
                    true,
                    c.sub,
                );
                if resp.clicked() {
                    gallery::open_clip(app, clip, out);
                }
            }
            nav(ui, r, c, "Вся галерея", "gallery", Tab::Gallery, app, out);
        }
        _ => {
            for (j, (title, value)) in [
                ("Профиль", format!("{}p{}", s.height, s.fps)),
                ("Мбит/с", s.mbps.to_string()),
                ("NVENC", if s.fast_nvenc { "P2" } else { "P4" }.into()),
            ]
            .iter()
            .enumerate()
            {
                let x = [18., 162., 266.][j];
                if j > 0 {
                    ui.painter().vline(
                        at(x - 14., 0.).x,
                        at(0., 66.).y..=at(0., 111.).y,
                        Stroke::new(1., c.line),
                    );
                }
                label(ui, at(x, 75.), Align2::LEFT_CENTER, title, 12., false, c.sub);
                label(
                    ui,
                    at(x, 98.),
                    Align2::LEFT_CENTER,
                    value,
                    18.,
                    true,
                    if j == 0 { c.accent } else { c.fg },
                );
            }
            divider(124.);
            for (j, (g, key, value)) in [
                ("memory", "Буфер повтора", format_bytes(st.memory as u64)),
                ("activity", "Пропущено кадров", st.drops.to_string()),
                (
                    "disk",
                    "Свободно на диске",
                    state.free_bytes.map_or_else(|| "—".into(), format_bytes),
                ),
            ]
            .iter()
            .enumerate()
            {
                let y = 145. + 27. * j as f32;
                icon(ui.painter(), at(26., y), g, 16., c.sub);
                label(ui, at(42., y), Align2::LEFT_CENTER, key, 13., false, c.sub);
                label(ui, at(354., y), Align2::RIGHT_CENTER, value, 13., true, c.fg);
            }
            nav(ui, r, c, "Видео и повтор", "tune", Tab::Quality, app, out);
        }
    }
}

fn entrance(elapsed: f32, i: usize) -> f32 {
    let delay = match i {
        0 => 0.,
        1 | 3 => ROW_DELAY,
        _ => 2. * ROW_DELAY,
    };
    let t = ((elapsed - delay) / ENTER_SECONDS).clamp(0., 1.);
    1. - (1. - t).powi(3)
}

impl VoidUi {
    /// Bounds of the current viewport in physical client pixels. Include egui's
    /// menus, tooltips, player and editor, but never their modal backdrops.
    #[must_use]
    pub fn overlay_regions(&self, ctx: &Context) -> Vec<[i32; 5]> {
        let screen = ctx.content_rect();
        let ppp = ctx.pixels_per_point();
        let physical = |r: Rect, radius: f32| {
            [
                (r.left() * ppp).floor() as i32,
                (r.top() * ppp).floor() as i32,
                (r.right() * ppp).ceil() as i32,
                (r.bottom() * ppp).ceil() as i32,
                (radius * ppp).round() as i32,
            ]
        };
        if !self.overlay_layout.widgets_only {
            return vec![physical(screen, 0.)];
        }
        let widgets = std::array::from_fn::<_, 5, _>(|i| Id::unique(("void-widget", i)));
        let layers = ctx.memory(|mem| {
            mem.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|id| matches!(id.order, Order::Middle | Order::Foreground | Order::Tooltip))
                .filter_map(|id| {
                    let transform = mem.to_global.get(&id).copied().unwrap_or_default();
                    let rect = (transform * mem.area_rect(id.id)?).intersect(screen);
                    let radius = if widgets.contains(&id.id)
                        || id.id == Id::unique("void-overlay-style")
                        || id.id == Id::unique("gallery-player")
                    {
                        22.
                    } else {
                        6.
                    };
                    (rect.is_positive() && rect.is_finite())
                        .then_some((id, physical(rect, radius * transform.scaling)))
                })
                .collect::<Vec<_>>()
        });
        // Area memory includes the preceding frame. Ignore closed layers immediately.
        let mut regions = ctx.graphics(|g| {
            layers
                .into_iter()
                // egui inserts Noop shapes for widgets at zero opacity.
                .filter_map(|(id, rect)| {
                    g.get(id)?
                        .all_entries()
                        .any(|s| !matches!(&s.shape, egui::Shape::Noop))
                        .then_some(rect)
                })
                .collect::<Vec<_>>()
        });
        regions.sort_unstable();
        regions.dedup();
        regions
    }
}

fn widgets(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    let screen = ctx.content_rect();
    let toolbar_skin = app.overlay_layout.toolbar.clone();
    let now = ctx.input(|i| i.time);
    let elapsed = (now - *app.overlay_started.get_or_insert(now)).max(0.) as f32;
    let opening = app.overlay_layout.animate && elapsed < ENTER_SECONDS + 2. * ROW_DELAY;
    if opening {
        ctx.request_repaint_after(std::time::Duration::from_millis(10));
    }
    if !app.overlay_layout.widgets_only && toolbar_skin.dim > 0. {
        let painter = ctx.layer_painter(LayerId::background());
        let fade = if opening { entrance(elapsed, 0) } else { 1. };
        painter.rect_filled(screen, 0, C::from_black_alpha((toolbar_skin.dim * fade * 2.55) as u8));
    }
    let margin = (screen.width() * 0.025).clamp(10., 52.);
    let bar_scale = (toolbar_skin.scale * 0.01)
        .min((screen.width() - 24.) / 544.)
        .min(screen.height() / 220.)
        .max(0.45);
    let bottom = toolbar_skin.position == "bottom";
    let head = (screen.height() * 0.024).clamp(10., 28.);
    let bar_height = bar_scale * 56.;
    let mut work = screen.shrink2(vec2(margin, head));
    if bottom {
        work.max.y -= bar_height + 14.;
    } else {
        work.min.y += bar_height + 14.;
    }
    let bar_pos = pos2(
        screen.center().x - 272. * bar_scale,
        if bottom { screen.bottom() - head - bar_height } else { screen.top() + head },
    );
    let mut factors = [bar_scale; 5];
    for (a, b) in [(1, 2), (3, 4)] {
        let total = |i: usize| {
            if app.overlay_layout.get(i).hidden {
                0.
            } else {
                HEIGHTS[i] * app.overlay_layout.get(i).scale * 0.01
            }
        };
        let fit = ((work.height() - 15.) / (total(a) + total(b)).max(1.)).min(1.);
        for j in [a, b] {
            factors[j] = (app.overlay_layout.get(j).scale * 0.01 * fit)
                .min((work.width() - 10.) / 744.)
                .max(0.35);
        }
    }
    let mut placed = Vec::<Rect>::new();
    for i in [1, 3, 2, 4, 0] {
        let w = app.overlay_layout.get(i).clone();
        if w.hidden && i != 0 {
            continue;
        }
        let scale = factors[i];
        let size = vec2(if i == 0 { 544. } else { 372. }, HEIGHTS[i]);
        let bounds = size * scale;
        let upper = if i > 1 && !app.overlay_layout.get(i - 1).hidden {
            HEIGHTS[i - 1] * factors[i - 1]
        } else {
            -14.
        };
        let mut pos = if i == 0 { bar_pos } else { position(&w, i, work, bounds, upper) };
        // Old profiles sometimes pinned both members of a column at the same origin.
        if i > 0 {
            for prev in &placed {
                let current = Rect::from_min_size(pos, bounds);
                if current.intersect(*prev).area() > 0.75 * current.area().min(prev.area()) {
                    if prev.bottom() + 14. + bounds.y <= work.bottom() + 1. {
                        pos.y = prev.bottom() + 14.;
                    } else if prev.top() - 14. - bounds.y >= work.top() - 1. {
                        pos.y = prev.top() - 14. - bounds.y;
                    }
                }
            }
            placed.push(Rect::from_min_size(pos, bounds));
        }
        let c = overlay_colors(&w, &state.settings);
        let order = if i == 0 { Order::Foreground } else { Order::Middle };
        let id = Id::unique(("void-widget", i));
        // Animate only the render transform. Drag coordinates and the saved
        // layout always refer to the final resting position.
        let reveal = if opening { entrance(elapsed, i) } else { 1. };
        let offset = if i == 0 {
            vec2(0., if bottom { 15. } else { -15. })
        } else if pos.x + bounds.x * 0.5 < screen.center().x {
            vec2(-18., 4.)
        } else {
            vec2(18., 4.)
        };
        let zoom = 1. - 0.025 * (1. - reveal);
        let origin = pos + offset * (1. - reveal) + bounds * (0.5 * (1. - zoom));
        ctx.set_transform_layer(
            LayerId::new(order, id),
            egui::emath::TSTransform::new(origin.to_vec2(), scale * zoom),
        );
        Area::new(id).order(order).fixed_pos(Pos2::ZERO).constrain(false).fade_in(false).show(
            ctx,
            |ui| {
                ui.set_min_size(size);
                ui.multiply_opacity(reveal);
                let r = Rect::from_min_size(ui.min_rect().min, size);
                ui.set_clip_rect(r.expand(9.));
                draw_panel(ui, r, &w, c);
                if i == 0 {
                    toolbar(ui, app, r, c, out);
                    return;
                }
                let bar = Rect::from_min_size(r.min, vec2(r.width(), 50.));
                ui.painter().hline(bar.x_range(), bar.bottom(), Stroke::new(1., c.line));
                icon(ui.painter(), bar.left_center() + vec2(27., 0.), GLYPHS[i], 18., c.accent);
                label(
                    ui,
                    bar.left_center() + vec2(46., 0.),
                    Align2::LEFT_CENTER,
                    NAMES[i],
                    15.,
                    true,
                    c.fg,
                );
                if !w.locked {
                    let handle = Rect::from_min_size(bar.min, vec2(252., 50.));
                    let drag = ui
                        .interact(handle, id.with("move"), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::Grab);
                    icon(ui.painter(), bar.left_center() + vec2(243., 0.), "grip", 18., c.sub);
                    if drag.dragged() {
                        let p = pos + drag.drag_delta() * scale - work.min;
                        let span = (work.size() - bounds).max(Vec2::splat(1.));
                        let item = app.overlay_layout.edit(i);
                        item.x = Some((p.x / span.x).clamp(0., 1.));
                        item.y = Some((p.y / span.y).clamp(0., 1.));
                    }
                }
                for (j, (g, tip)) in [
                    ("tune", "Настроить виджет"),
                    ("pin", if w.locked { "Открепить" } else { "Закрепить" }),
                    ("close", "Скрыть виджет"),
                ]
                .iter()
                .enumerate()
                {
                    let b = Rect::from_center_size(
                        bar.right_center() - vec2(99. - 36. * j as f32, 0.),
                        vec2(32., 32.),
                    );
                    if Action::new("", g)
                        .kind(if j == 1 && w.locked { Kind::Tinted } else { Kind::Ghost })
                        .draw(ui, b, c, ("widget-action", i, j))
                        .on_hover_text(*tip)
                        .clicked()
                    {
                        match j {
                            0 => app.customizer = Some(i),
                            1 => app.overlay_layout.edit(i).locked = !w.locked,
                            _ => app.overlay_layout.edit(i).hidden = true,
                        }
                    }
                }
                content(ui, r, c, i, app, state, out);
            },
        );
    }
}
fn edit_widget(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    let Some(mut i) = app.customizer else {
        return;
    };
    let mut close = false;
    let c = overlay_colors(app.overlay_layout.get(i), &state.settings);
    let mut prefs = state.settings.clone();
    let mut changed = false;
    let result = egui::Modal::new(Id::unique("void-overlay-style"))
        .frame(
            egui::Frame::new()
                .inner_margin(21)
                .corner_radius(22)
                .fill(C::from_rgba_unmultiplied(22, 23, 36, 249))
                .stroke(Stroke::new(1.2, C::from_white_alpha(63))),
        )
        .show(ctx, |ui| {
            ui.visuals_mut().override_text_color = Some(C::from_rgb(239, 238, 250));
            ui.visuals_mut().widgets.inactive.bg_fill = c.accent;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = C::from_rgb(40, 41, 56);
            ui.set_width(420.);
            ui.spacing_mut().item_spacing.y = 11.;
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(vec2(20., 28.), Sense::hover());
                icon(ui.painter(), badge.center(), "palette", 19., c.accent);
                ui.heading("Настроить оверлей");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(34., 34.), Sense::hover());
                    if Action::new("", "close").draw(ui, r, c, "dismiss").clicked() {
                        close = true;
                    }
                });
            });
            egui::ComboBox::from_id_salt("which-widget")
                .selected_text(NAMES[i])
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for (k, name) in NAMES.iter().enumerate() {
                        ui.selectable_value(&mut i, k, *name);
                    }
                });
            app.customizer = Some(i);
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 202.).clamp(176., 540.))
                .show(ui, |ui| {
                    if i == 0 {
                        for (name, value) in [
                            ("Размытие только под виджетами", &mut app.overlay_layout.widgets_only),
                            ("Анимация появления", &mut app.overlay_layout.animate),
                        ] {
                            ui.horizontal(|ui| {
                                ui.label(name);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        design::toggle(ui, value, c.accent);
                                    },
                                );
                            });
                        }
                        if app.overlay_layout.widgets_only {
                            ui.small("Клики между виджетами передаются игре.");
                        }
                        ui.separator();
                    }
                    let local = app.overlay_layout.widgets_only;
                    let w = app.overlay_layout.edit(i);
                    if i == 0 {
                        ui.horizontal(|ui| {
                            ui.label("Расположение");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.selectable_value(
                                        &mut w.position,
                                        "bottom".to_owned(),
                                        "Снизу",
                                    );
                                    ui.selectable_value(
                                        &mut w.position,
                                        "top".to_owned(),
                                        "Сверху",
                                    );
                                },
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label("Показывать");
                            let mut shown = !w.hidden;
                            if design::toggle(ui, &mut shown, c.accent) {
                                w.hidden = !shown;
                            }
                            ui.add_space(38.);
                            ui.label("Закрепить");
                            design::toggle(ui, &mut w.locked, c.accent);
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Показывать на скриншотах и в Discord").strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            changed |= design::toggle(ui, &mut prefs.share_overlay, c.accent);
                        });
                    });
                    ui.small(if !prefs.share_overlay {
                        "Оверлей скрыт от захвата экрана."
                    } else if state.sharing_active {
                        "Оверлей виден на демонстрации всего экрана."
                    } else {
                        "Оверлей скрыт, пока VOID проверяет исключение из записи."
                    });
                    ui.horizontal(|ui| {
                        ui.label("Уведомления поверх окон");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            changed |= design::toggle(ui, &mut prefs.notifications, c.accent);
                            if ui
                                .add_enabled(prefs.notifications, egui::Button::new("Проверить"))
                                .clicked()
                            {
                                out.push(UiCommand::TestNotice);
                            }
                        });
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        for (id, title, g) in
                            [("glass", "Liquid Glass", "drop"), ("matte", "Матовый", "layers")]
                        {
                            let (r, _) = ui.allocate_exact_size(vec2(199., 40.), Sense::hover());
                            if Action::new(title, g)
                                .kind(if w.material == id { Kind::Tinted } else { Kind::Normal })
                                .draw(ui, r, c, ("material", id))
                                .clicked()
                            {
                                id.clone_into(&mut w.material);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Акцент");
                        ui.add_space(37.);
                        for &(id, title, color) in std::iter::once(&(
                            "global",
                            "Как в приложении",
                            accent_color(&prefs.accent),
                        ))
                        .chain(theme::ACCENTS)
                        {
                            let (r, b) = ui.allocate_exact_size(vec2(31., 32.), Sense::click());
                            if w.tone == id {
                                ui.painter().circle_stroke(
                                    r.center(),
                                    15.,
                                    Stroke::new(2., c.accent),
                                );
                            }
                            if id == "global" {
                                icon(ui.painter(), r.center(), "palette", 19., c.fg);
                            } else {
                                ui.painter().circle_filled(r.center(), 11.8, color);
                            }
                            if b.on_hover_text(title).clicked() {
                                id.clone_into(&mut w.tone);
                            }
                        }
                    });
                    for (name, value, range) in [
                        ("Непрозрачность", &mut w.opacity, 35.0..=100.0),
                        ("Масштаб", &mut w.scale, 70.0..=140.0),
                        ("Затемнение игры", &mut w.dim, 0.0..=75.0),
                    ] {
                        if (i != 0 || local) && name == "Затемнение игры" {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            ui.add_sized([146., 30.], egui::Label::new(name));
                            ui.spacing_mut().slider_width = 180.;
                            ui.add(egui::Slider::new(value, range).step_by(1.).show_value(false));
                            ui.label(format!("{value:.0}%"));
                        });
                    }
                    ui.small("Изменения сохраняются автоматически.");
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Сбросить всё").clicked() {
                    app.overlay_layout = OverlayLayout { loaded: true, ..Default::default() };
                }
                if ui
                    .button(if i == 0 {
                        "Сбросить панель"
                    } else {
                        "Сбросить виджет"
                    })
                    .clicked()
                {
                    *app.overlay_layout.edit(i) = OverlayLayout::default().get(i).clone();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(86., 38.), Sense::hover());
                    if Action::new("Готово", "")
                        .kind(Kind::Primary)
                        .draw(ui, r, c, "accept")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        });
    if result.should_close() || close {
        app.customizer = None;
    }
    if changed {
        out.push(UiCommand::UpdateSettings(Box::new(prefs)));
    }
}

pub fn render(app: &mut VoidUi, ctx: &Context, state: &UiState, out: &mut Vec<UiCommand>) {
    if !app.overlay_layout.loaded {
        app.overlay_layout = OverlayLayout::from_settings(&state.settings);
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape))
        && app.customizer.is_none()
        && app.player_dialog.is_none()
        && app.monitor_dialog.is_none()
        && !egui::Popup::is_any_open(ctx)
    {
        out.push(UiCommand::HideToTray);
        return;
    }
    let old = app.overlay_layout.clone();
    widgets(app, ctx, state, out);
    edit_widget(app, ctx, state, out);
    if app.overlay_layout != old {
        let mut cfg = state.settings.clone();
        app.overlay_layout.persist(&mut cfg);
        out.push(UiCommand::UpdateSettings(Box::new(cfg)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mask_at(
        ctx: &Context,
        app: &mut VoidUi,
        state: &UiState,
        time: f64,
        scale: f32,
    ) -> Vec<[i32; 5]> {
        let mut rects = Vec::new();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.));
        let mut raw =
            egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        if let Some(info) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
            info.native_pixels_per_point = Some(scale);
        }
        ctx.run_ui(raw, |root| {
            let _ = app.render(root, state);
            rects = app.overlay_regions(root.ctx());
        })
        .drop_without_applying_deltas();
        rects
    }

    #[test]
    fn opening_moves_the_regions_then_stops_and_preserves_layout() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let state = UiState { overlay: true, ..Default::default() };
        mask_at(&ctx, &mut app, &state, 0., 1.);
        let layout = app.overlay_layout.clone();
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.015, 1.).len(), 1);
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.040, 1.).len(), 3);
        let start = mask_at(&ctx, &mut app, &state, 0.06, 1.);
        let middle = mask_at(&ctx, &mut app, &state, 0.11, 1.);
        let end = mask_at(&ctx, &mut app, &state, 0.24, 1.);
        assert_eq!(end.len(), 5, "{end:?}");
        assert_ne!(start, middle);
        assert_ne!(middle, end);
        assert_eq!(end, mask_at(&ctx, &mut app, &state, 2., 1.));
        // Header begins at 2.4% of screen height, so the top rounds down from 95.92.
        assert!(end.contains(&[48, 95, 420, 413, 22]), "{end:?}");
        assert!(end.iter().all(|&[x, y, r, b, _]| 960 < x || 960 >= r || 540 < y || 540 >= b));
        assert_eq!(app.overlay_layout, layout);
        app.reset_transient();
        mask_at(&ctx, &mut app, &state, 3., 1.);
        assert_eq!(start, mask_at(&ctx, &mut app, &state, 3.06, 1.));
    }

    #[test]
    fn dpi_hidden_widgets_editor_and_instant_open_use_the_same_mask() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let mut state = UiState { overlay: true, ..Default::default() };
        state.settings.other.insert(
            "overlayLayout".into(),
            serde_json::json!({
                "animate":false, "capture":{"scale":120}, "audio":{"hidden":true}
            }),
        );
        mask_at(&ctx, &mut app, &state, 0., 1.25);
        let fixed = mask_at(&ctx, &mut app, &state, 0.01, 1.25);
        assert_eq!(fixed.len(), 4, "{fixed:?}");
        assert!(fixed.contains(&[60, 119, 618, 596, 33]), "{fixed:?}");
        assert_eq!(fixed, mask_at(&ctx, &mut app, &state, 0.3, 1.25));
        app.customize_toolbar();
        mask_at(&ctx, &mut app, &state, 0.35, 1.25);
        let editor = mask_at(&ctx, &mut app, &state, 0.55, 1.25);
        assert_eq!(editor.len(), 5, "{editor:?}");
        assert!(editor.iter().any(|&[x, y, r, b, _]| x < 1200 && r > 1200 && y < 675 && b > 675));
        app.customizer = None;
        assert_eq!(fixed, mask_at(&ctx, &mut app, &state, 0.6, 1.25));
        app.overlay_layout.widgets_only = false;
        app.overlay_layout.persist(&mut state.settings);
        assert_eq!(OverlayLayout::from_settings(&state.settings), app.overlay_layout);
        assert_eq!(mask_at(&ctx, &mut app, &state, 0.7, 1.25), [[0, 0, 2400, 1350, 0]]);
    }

    #[test]
    fn legacy_widget_positions_and_personal_style_survive() {
        let mut cfg = Settings::default();
        cfg.other.insert("overlayLayout".into(),serde_json::json!({"audio":{"x":110,"y":95,"tone":"mint","locked":true},"capture":{"scale":991,"opacity":2},"clips":{"hidden":true}}));
        let layout = OverlayLayout::from_settings(&cfg);
        assert_eq!(layout.capture.scale, 140.);
        assert_eq!(layout.capture.opacity, 35.);
        assert!(layout.clips.hidden && !layout.quality.hidden);
        assert!(layout.audio.locked);
        layout.persist(&mut cfg);
        assert_eq!(OverlayLayout::from_settings(&cfg), layout);
        let work = Rect::from_min_size(Pos2::ZERO, vec2(1060., 625.));
        assert_eq!(position(&layout.audio, 2, work, vec2(372., 234.), 330.), pos2(110., 95.));
    }

    #[test]
    fn overlay_receives_clicks_at_native_and_scaled_positions() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        for scale in [1., 1.3] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            let mut state = UiState { overlay: true, ..Default::default() };
            state.settings.other.insert(
                "overlayLayout".into(),
                serde_json::json!({"animate":false,"capture":{"scale":scale*100.}}),
            );
            state.status.replay = true;
            state.status.seconds = 10.;
            let mut actions = Vec::new();
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.));
            let mut frame = |events| {
                ctx.run_ui(
                    RawInput { screen_rect: Some(screen), events, ..Default::default() },
                    |ui| {
                        actions.extend(app.render(ui, &state));
                    },
                )
                .drop_without_applying_deltas();
            };
            for _ in 0..4 {
                frame(Vec::new());
            }
            let start = pos2(48., 96.);
            let key = start + vec2(130., 279.) * scale;
            let delta = vec2(115., 60.);
            let press = |pos, pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            for step in 0..3 {
                let pos = match step {
                    0 => key,
                    1 => start + vec2(85., 24.) * scale,
                    _ => key + delta,
                };
                frame(vec![Event::PointerMoved(pos)]);
                frame(vec![press(pos, true)]);
                let end = if step == 1 { pos + delta } else { pos };
                frame(vec![Event::PointerMoved(end)]);
                frame(vec![press(end, false)]);
                frame(Vec::new());
                frame(Vec::new());
            }
            assert_eq!(
                actions
                    .iter()
                    .filter(|a| matches!(a, UiCommand::Capture(CaptureCommand::Clip)))
                    .count(),
                2,
                "scale={scale}, {actions:?}"
            );
            assert!(actions.iter().any(|a| matches!(a, UiCommand::UpdateSettings(_))));
        }
    }
}
