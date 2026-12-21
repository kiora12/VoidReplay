//! Shared primitives for the panel and floating tools, in logical points.
use crate::{
    icons::icon,
    theme::{Colors, INK, mix},
};
use egui::{
    Align2, Color32 as C, FontId, Frame, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    Ui, vec2,
};
pub(crate) fn label(
    ui: &Ui,
    at: Pos2,
    anchor: Align2,
    text: &str,
    size: f32,
    strong: bool,
    color: C,
) -> Rect {
    let font = if strong { FontId::monospace(size) } else { FontId::proportional(size) };
    ui.painter().text(at, anchor, text, font, color)
}
pub(crate) fn clipped(ui: &Ui, rect: Rect, text: &str, size: f32, strong: bool, color: C) {
    let font = if strong { FontId::monospace(size) } else { FontId::proportional(size) };
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_rows = 1;
    job.wrap.max_width = rect.width().max(0.0);
    job.wrap.break_anywhere = true;
    let g = ui.painter().layout_job(job);
    ui.painter().galley(rect.left_center() - vec2(0., g.size().y / 2.), g, color);
}
pub(crate) fn card(ui: &mut Ui, c: Colors, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(c.card)
        .stroke(Stroke::new(1., c.line))
        .corner_radius(c.radius)
        .inner_margin(18)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
}
pub(crate) fn toggle(ui: &mut Ui, on: &mut bool, accent: C) -> bool {
    let (r, mut resp) = ui.allocate_exact_size(vec2(42., 24.), Sense::click());
    let hit = resp.clicked();
    if hit {
        *on = !*on;
        resp.mark_changed();
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if *on { accent } else { C::from_rgb(77, 76, 92) };
    ui.painter().rect(
        r,
        12,
        fill,
        Stroke::new(1., if resp.hovered() { accent } else { C::TRANSPARENT }),
        StrokeKind::Inside,
    );
    ui.painter().circle_filled(
        r.center() + vec2(if *on { 9. } else { -9. }, 0.),
        8.,
        if *on { INK } else { C::WHITE },
    );
    hit
}
pub(crate) fn logo(ui: &Ui, r: Rect, c: Colors) {
    let p = |x: f32, y: f32| r.min + vec2(x / 41. * r.width(), y / 35. * r.height());
    for (points, color) in [
        (vec![p(0., 2.), p(10., 2.), p(22., 31.), p(18., 35.)], c.accent),
        (vec![p(18., 24.), p(30., 2.), p(41., 2.), p(22., 35.), p(18., 35.)], c.accent),
        (vec![p(14., 2.), p(26., 2.), p(20., 12.)], c.fg),
    ] {
        ui.painter().add(Shape::convex_polygon(points, color, Stroke::NONE));
    }
}
pub(crate) fn shell(ui: &Ui, r: Rect, c: Colors) {
    ui.painter().rect(r, c.radius, c.card, Stroke::new(1., c.line), StrokeKind::Inside);
}
pub(crate) fn hit(
    ui: &Ui,
    r: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    enabled: bool,
) -> Response {
    let resp = ui.interact(
        r,
        ui.make_persistent_id(id),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    if resp.has_focus() {
        ui.painter().rect_stroke(
            r.expand(2.),
            10,
            Stroke::new(1.5, ui.visuals().hyperlink_color),
            StrokeKind::Outside,
        );
    }
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}
#[derive(Clone, Copy, Default)]
pub(crate) enum Kind {
    #[default]
    Normal,
    Primary,
    Danger,
    Ghost,
    Tinted,
    Disabled,
}
pub(crate) struct Action<'a> {
    pub name: &'a str,
    pub icon: &'a str,
    pub key: &'a str,
    pub kind: Kind,
}
impl<'a> Action<'a> {
    pub(crate) const fn new(name: &'a str, icon: &'a str) -> Self {
        Self { name, icon, key: "", kind: Kind::Normal }
    }
    pub(crate) const fn key(mut self, key: &'a str) -> Self {
        self.key = key;
        self
    }
    pub(crate) const fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }
    pub(crate) fn draw(
        self,
        ui: &Ui,
        r: Rect,
        c: Colors,
        id: impl std::hash::Hash + std::fmt::Debug,
    ) -> Response {
        let enabled = !matches!(self.kind, Kind::Disabled);
        let resp = hit(ui, r, id, enabled);
        let (mut bg, fg, line) = match self.kind {
            Kind::Primary => (c.accent, if c.fg == INK { C::WHITE } else { INK }, C::TRANSPARENT),
            Kind::Danger => (
                super::theme::RED.gamma_multiply(0.12),
                super::theme::RED,
                super::theme::RED.gamma_multiply(0.22),
            ),
            Kind::Ghost => (C::TRANSPARENT, c.sub, C::TRANSPARENT),
            Kind::Tinted => (c.accent.gamma_multiply(0.1), c.accent, c.accent.gamma_multiply(0.18)),
            Kind::Disabled => {
                (c.fg.gamma_multiply(0.025), c.sub.gamma_multiply(0.63), c.fg.gamma_multiply(0.045))
            }
            Kind::Normal => (c.fg.gamma_multiply(0.05), c.fg, c.line),
        };
        if resp.hovered() && enabled {
            bg = if matches!(self.kind, Kind::Primary) {
                mix(bg, C::WHITE, 0.18)
            } else {
                c.accent.gamma_multiply(0.19)
            };
        }
        let rr = if resp.is_pointer_button_down_on() && enabled { r.shrink(1.) } else { r };
        ui.painter().rect(rr, 11, bg, Stroke::new(1., line), StrokeKind::Inside);
        let size = (r.height() * 0.36).clamp(12., 14.);
        let gap = if self.icon.is_empty() {
            0.
        } else if self.name.is_empty() {
            18.
        } else {
            26.
        };
        let w = |text: &str, font: FontId| {
            ui.painter().layout_no_wrap(text.to_owned(), font, fg).size().x
        };
        let text = w(self.name, FontId::monospace(size));
        let mut kw =
            if self.key.is_empty() { 0. } else { w(self.key, FontId::monospace(12.)) + 12. };
        if text + kw + gap + 18. > r.width() {
            kw = 0.;
        }
        let space = (r.width() - gap - kw - 8.).max(0.);
        let tw = text.min(space);
        let mut p = r.center() - vec2((gap + tw + kw + if kw > 0. { 8. } else { 0. }) / 2., 0.);
        if gap > 0. {
            icon(
                ui.painter(),
                p + vec2(9., 0.),
                self.icon,
                18.,
                if self.icon == "record" { super::theme::RED } else { fg },
            );
            p.x += gap;
        }
        if !self.name.is_empty() {
            clipped(
                ui,
                Rect::from_center_size(p + vec2(tw / 2. + 0.5, 0.), vec2(tw + 1., r.height())),
                self.name,
                size,
                true,
                fg,
            );
        }
        if kw > 0. {
            let key = Rect::from_center_size(p + vec2(tw + 8. + kw / 2., 0.), vec2(kw, 22.));
            ui.painter().rect_filled(key, 6, fg.gamma_multiply(0.11));
            label(ui, key.center(), Align2::CENTER_CENTER, self.key, 12., true, fg);
        }
        resp
    }
}
pub(crate) fn meter(ui: &Ui, r: Rect, ratio: f32, n: u16, active: C, empty: C) {
    let width = r.width() / f32::from(n);
    for i in 0..n {
        let fill = if (f32::from(i)) < ratio * f32::from(n) { active } else { empty };
        let rr = Rect::from_min_size(
            r.min + vec2(f32::from(i) * width, 0.),
            vec2((width - 2.).max(1.), r.height()),
        );
        ui.painter().rect_filled(rr, 0, fill);
    }
}
pub(crate) fn glass(ui: &Ui, bounds: Rect, from: C, to: C, radius: u8) {
    let mut mesh = egui::Mesh::default();
    let rad = f32::from(radius).min(bounds.height() / 2.).min(bounds.width() / 2.);
    let rad2 = vec2(rad, rad);
    let inner = bounds.shrink2(rad2);
    mesh.colored_vertex(bounds.center(), mix(from, to, 0.5));
    for (i, corner) in (0_u8..).zip([
        inner.right_bottom(),
        inner.left_bottom(),
        inner.left_top(),
        inner.right_top(),
    ]) {
        for j in 0_u8..=12 {
            let angle = (f32::from(i) + f32::from(j) / 12.) * std::f32::consts::FRAC_PI_2;
            let point = corner + vec2(angle.cos(), angle.sin()) * rad;
            let weight = ((point.x - bounds.left()) / bounds.width())
                .mul_add(0.66, (point.y - bounds.top()) / bounds.height() * 0.34);
            mesh.colored_vertex(point, mix(from, to, weight));
        }
    }
    for k in 1..=52 {
        mesh.add_triangle(0, k, if k == 52 { 1 } else { k + 1 });
    }
    ui.painter().add(Shape::mesh(mesh));
}

/// Project a bounded playback fraction onto the logical pixel grid.
#[expect(
    clippy::cast_possible_truncation,
    reason = "egui positions use f32, the input is clamped to the unit interval"
)]
pub(crate) const fn fraction(value: f64) -> f32 {
    value.clamp(0., 1.) as f32
}

/// The ring retains the previous keyframe. Show only the requested portion,
/// without truncating media, changing the gallery or the recording timer.
pub(crate) fn replay_progress(seconds: f64, before: i64) -> (f64, f64) {
    let limit = f64::from(u32::try_from(before.max(1)).unwrap_or(u32::MAX));
    (seconds.max(0.).min(limit), limit)
}

#[test]
fn replay_progress_hides_only_the_keyframe_margin() {
    for (actual, before, expected) in [
        (31., 30, "00:30"),
        (7.9, 30, "00:07"),
        (0., 30, "00:00"),
        (91., 90, "01:30"),
        (1.7, 1, "00:01"),
    ] {
        let (shown, limit) = replay_progress(actual, before);
        assert_eq!(crate::format_duration_mmss(shown), expected);
        assert!(shown <= limit);
    }
}
