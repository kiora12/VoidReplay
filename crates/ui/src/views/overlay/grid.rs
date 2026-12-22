//! Layout in global egui points. The toolbar has its own strip outside `work`.
//! A drag is a transaction: preview against the original board, commit once.
use super::{
    ALL, C, Colors, Context, HEIGHTS, Id, LayerId, Order, OverlayLayout, Pos2, Rect, Stroke,
    StrokeKind, Vec2, VoidUi, design, pos2, position, vec2,
};

const STEP: f32 = 4.;
const GAP: f32 = 10.;
const ORDER: [usize; 4] = [1, 3, 2, 4];

pub(super) struct Geometry {
    pub(super) work: Rect,
    pub(super) bar_pos: Pos2,
    pub(super) factors: [f32; ALL],
}

// Keep a feasible two-column layout at every DPI and zoom. Applying a lower
// bound *after* fitting can exceed the available height on a small display.
pub(super) fn geometry(layout: &OverlayLayout, screen: Rect) -> Option<Geometry> {
    if !screen.is_finite() || screen.width() < 96. || screen.height() < 96. {
        return None;
    }
    let margin = (screen.width() * 0.025).clamp(10., 52.);
    let head = (screen.height() * 0.024).clamp(10., 28.);
    let bar_scale = (layout.toolbar.scale * 0.01)
        .min((screen.width() - 24.) / 544.)
        .min(screen.height() / 220.);
    let bar_height = bar_scale * 56.;
    let mut work = screen.shrink2(vec2(margin, head));
    let y = if layout.toolbar.position == "bottom" {
        work.max.y -= bar_height + 14.;
        screen.bottom() - head - bar_height
    } else {
        work.min.y += bar_height + 14.;
        screen.top() + head
    };
    let bar_pos = pos2((-272_f32).mul_add(bar_scale, screen.center().x), y);
    let mut factors = [bar_scale; ALL];
    for pair in [[1, 2], [3, 4]] {
        let height = pair
            .iter()
            .filter(|&&i| !layout.get(i).hidden)
            .map(|&i| HEIGHTS.get(i).copied().unwrap_or_default() * layout.get(i).scale * 0.01)
            .sum::<f32>();
        let fit = ((work.height() - 15.) / height.max(1.)).min(1.);
        for i in pair {
            if let Some(factor) = factors.get_mut(i) {
                *factor = (layout.get(i).scale * 0.01 * fit).min((work.width() - GAP) / 744.);
            }
        }
    }
    Some(Geometry { work, bar_pos, factors })
}

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Cards([Option<Rect>; ALL]);

impl Cards {
    pub(super) fn get(&self, i: usize) -> Option<Rect> {
        self.0.get(i).copied().flatten()
    }

    fn set(&mut self, i: usize, rect: Rect) {
        if let Some(slot) = self.0.get_mut(i) {
            *slot = Some(rect);
        }
    }

    fn iter(&self) -> impl Iterator<Item = (usize, Rect)> + '_ {
        self.0.iter().enumerate().filter_map(|(i, r)| r.map(|rect| (i, rect)))
    }

    fn vacant(&self, r: Rect) -> bool {
        // Allow subpixel roundoff when normalized coordinates are restored.
        let margin = r.expand(GAP - 0.01);
        self.iter().all(|(_, other)| !margin.intersects(other))
    }

    // Only the preferred position, work edges and obstacle edges can minimize
    // distance on each axis. At most four cards, independent of display size.
    fn nearest(&self, work: Rect, desired: Rect) -> Option<Rect> {
        let size = desired.size();
        let limit = work.min + (work.size() - size).max(Vec2::ZERO);
        let start = desired.min.clamp(work.min, limit);
        let initial = Rect::from_min_size(start, size);
        if self.vacant(initial) {
            return Some(initial);
        }
        let mut xs = vec![start.x, work.left(), limit.x];
        let mut ys = vec![start.y, work.top(), limit.y];
        for (_, obstacle) in self.iter() {
            xs.extend([obstacle.left() - GAP - size.x, obstacle.right() + GAP]);
            ys.extend([obstacle.top() - GAP - size.y, obstacle.bottom() + GAP]);
        }
        let mut best = None;
        let mut distance = f32::INFINITY;
        for x in xs {
            for &y in &ys {
                let p = pos2(x, y).clamp(work.min, limit);
                let d = p.distance_sq(start);
                if d < distance {
                    let rect = Rect::from_min_size(p, size);
                    if self.vacant(rect) {
                        distance = d;
                        best = Some(rect);
                    }
                }
            }
        }
        best
    }

    fn fit(self, work: Rect, order: impl IntoIterator<Item = usize>) -> Option<Self> {
        let mut placed = Self::default();
        for i in order {
            if let Some(rect) = self.get(i) {
                placed.set(i, placed.nearest(work, rect)?);
            }
        }
        Some(placed)
    }

    fn restore(layout: &OverlayLayout, work: Rect, factors: [f32; ALL]) -> Self {
        let mut saved = Self::default();
        let mut defaults = Self::default();
        for i in ORDER {
            let item = layout.get(i);
            if item.hidden {
                continue;
            }
            let Some((&scale, &height)) = factors.get(i).zip(HEIGHTS.get(i)) else { continue };
            let size = vec2(372., height) * scale;
            let upper = defaults.get(i - 1).map_or(-14., |r| r.height());
            saved.set(i, Rect::from_min_size(position(item, i, work, size, upper), size));
            let x = if i >= 3 { work.right() - size.x } else { work.left() };
            let y = if i == 2 || i == 4 { work.top() + upper + 14. } else { work.top() };
            defaults.set(i, Rect::from_min_size(pos2(x, y), size));
        }
        // On a very small screen an old free-form layout may no longer fit.
        // Fall back to the two columns sized by the caller, without overwriting
        // the user's coordinates when the game temporarily changes resolution.
        let mut order = ORDER;
        order.sort_by_key(|&i| !layout.get(i).locked);
        saved.fit(work, order).unwrap_or(defaults)
    }

    fn plan(
        self,
        layout: &OverlayLayout,
        work: Rect,
        moving: usize,
        drag: Rect,
        swap: Option<usize>,
    ) -> Self {
        let mut proposed = self;
        proposed.set(moving, drag);
        if let Some(other) = swap
            && let (Some(a), Some(b)) = (self.get(moving), self.get(other))
        {
            proposed.set(moving, Rect::from_min_size(b.min, a.size()));
            proposed.set(other, Rect::from_min_size(a.min, b.size()));
        }
        let mut order = ORDER;
        order.sort_by_key(|&i| {
            if layout.get(i).locked {
                0
            } else if i == moving {
                1
            } else if Some(i) == swap {
                2
            } else {
                3
            }
        });
        if let Some(plan) = proposed.fit(work, order) {
            return plan;
        }
        // No space for the displaced card. Try the nearest hole without
        // disturbing any neighbours, then keep the original valid layout.
        let mut fallback = self;
        fallback.set(moving, drag);
        order.sort_by_key(|&i| i == moving);
        fallback.fit(work, order).unwrap_or(self)
    }

    fn save(self, layout: &mut OverlayLayout, work: Rect) {
        for (i, r) in self.iter() {
            let item = layout.edit(i);
            if item.locked {
                continue;
            }
            let offset = r.min - work.min;
            let span = (work.size() - r.size()).max(Vec2::splat(1.));
            item.x = Some((offset.x / span.x).clamp(0., 1.));
            item.y = Some((offset.y / span.y).clamp(0., 1.));
        }
    }
}

fn snap(point: Pos2, work: Rect, size: Vec2) -> Rect {
    let span = (work.size() - size).max(Vec2::ZERO);
    let offset = point - work.min;
    let axis = |value: f32, end: f32| {
        if value >= STEP.mul_add(-0.5, end) {
            end
        } else {
            ((value / STEP).round() * STEP).clamp(0., end)
        }
    };
    Rect::from_min_size(work.min + vec2(axis(offset.x, span.x), axis(offset.y, span.y)), size)
}

fn central(rect: Rect, pointer: Pos2, speed: f32) -> bool {
    // At speed a glancing pass should push, but a direct centre hit still swaps.
    let inset = (speed / 1800.).clamp(0., 1.).mul_add(0.16, 0.22);
    rect.shrink2(rect.size() * inset).contains(pointer)
}

#[derive(Debug)]
#[expect(clippy::redundant_pub_crate, reason = "only re-exported internally for VoidUi")]
pub(crate) struct Drag {
    index: usize,
    work: Rect,
    start: Pos2,
    grab: Vec2,
    last: Pos2,
    last_move: f64,
    speed: f32,
    since: f64,
    preview: Cards,
    swap: Option<usize>,
}

impl Drag {
    pub(super) fn new(index: usize, start: Pos2, pos: Pos2, work: Rect, now: f64) -> Self {
        Self {
            index,
            work,
            start,
            grab: start - pos,
            last: start,
            last_move: now,
            speed: 0.,
            since: now,
            preview: Cards::default(),
            swap: None,
        }
    }
    pub(super) const fn index(&self) -> usize {
        self.index
    }
    pub(super) fn moving(&self, i: usize) -> bool {
        self.index == i && self.preview.get(i).is_some()
    }
    pub(super) fn zones(&self) -> impl Iterator<Item = (usize, Rect)> + '_ {
        self.preview.iter()
    }

    fn update(&mut self, pointer: Pos2, now: f64) {
        if self.last != pointer {
            let dt = design::fraction(now - self.last_move).max(0.001);
            self.speed = pointer.distance(self.last) / dt;
            self.last_move = now;
            self.last = pointer;
        } else if now - self.last_move > 0.1 {
            self.speed = 0.;
        }
    }

    pub(super) fn paint(&self, ctx: &Context, c: Colors, now: f64, animate: bool) {
        if !self.moving(self.index) {
            return;
        }
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let paint = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("void-drop")));
        let phase = design::fraction((now - self.since).rem_euclid(1.));
        let pulse =
            if animate { (phase * std::f32::consts::TAU).sin().mul_add(0.16, 0.82) } else { 1. };
        for (i, rect) in self.zones() {
            let primary = i == self.index;
            let area = rect.shrink(2.);
            let accent = c.accent.gamma_multiply(if primary { pulse } else { pulse * 0.72 });
            paint.rect_filled(area, 15, accent.gamma_multiply(if primary { 0.17 } else { 0.09 }));
            paint.rect_stroke(
                area.shrink(2.),
                14,
                Stroke::new(6., accent.gamma_multiply(0.17)),
                StrokeKind::Inside,
            );
            paint.rect_stroke(area, 15, Stroke::new(2., accent), StrokeKind::Inside);
            if !primary {
                continue;
            }
            // Faint major lines only inside the candidate zone. The actual
            // snap step is finer and the game stays clear outside the cards.
            let step = STEP * 6.;
            let line = Stroke::new(1., accent.gamma_multiply(0.14));
            for n in 1_u8..=24 {
                let offset = f32::from(n) * step;
                if offset < area.width() - 12. {
                    paint.vline(area.left() + offset, area.y_range().shrink(8.), line);
                }
                if offset < area.height() - 12. {
                    paint.hline(area.x_range().shrink(8.), area.top() + offset, line);
                }
            }
            let caption = if self.swap.is_some() {
                "Поменять местами"
            } else if self.zones().count() > 1 {
                "Сдвинуть"
            } else {
                "Переместить"
            };
            let text = paint.layout_no_wrap(
                crate::locale::display(ctx, caption),
                egui::FontId::proportional(14.),
                C::WHITE,
            );
            let pill = Rect::from_center_size(area.center(), text.size() + vec2(24., 12.));
            if area.contains_rect(pill) {
                paint.rect_filled(pill, 15, C::from_black_alpha(212));
                paint.rect_stroke(pill, 15, Stroke::new(1., accent), StrokeKind::Inside);
                paint.galley(pill.center() - text.size() * 0.5, text, C::WHITE);
            }
        }
        if animate {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
}

#[derive(Clone, Copy)]
struct Motion {
    at: f64,
    start: Cards,
    target: Cards,
    work: Rect,
    moved: usize,
}

impl Motion {
    fn sample(self, now: f64, ctx: &Context) -> Cards {
        let t = design::fraction((now - self.at) / 0.16).clamp(0., 1.);
        let progress = 1. - (1. - t).powi(3);
        let mut result = self.target;
        for (i, dest) in self.target.iter() {
            if self.moved != i
                && let Some(src) = self.start.get(i)
                && src != dest
            {
                result.set(i, Rect::from_min_size(src.min.lerp(dest.min, progress), dest.size()));
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(12));
        result
    }
}

pub(super) fn arrange(
    app: &mut VoidUi,
    ctx: &Context,
    work: Rect,
    factors: [f32; ALL],
    now: f64,
) -> Cards {
    let layout = &mut app.overlay_layout;
    if layout.compact {
        app.overlay_drag = None;
        return Cards::default();
    }
    let mut cards = Cards::restore(layout, work, factors);
    let id = Id::unique("widget-settle");
    let animate = layout.animate && !app.reduced_effects;
    let Some(mut drag) = app.overlay_drag.take() else {
        if animate
            && !ctx.input(|i| i.pointer.any_down())
            && let Some(motion) = ctx.data(|d| d.get_temp::<Motion>(id))
            && motion.work == work
            && (0.0..0.16).contains(&(now - motion.at))
            && motion.target.iter().all(|(i, r)| {
                cards.get(i).is_some_and(|v| v.min.distance(r.min) < 0.1 && v.size() == r.size())
            })
        {
            return motion.sample(now, ctx);
        }
        ctx.data_mut(|d| d.remove::<Motion>(id));
        return cards;
    };
    let i = drag.index;
    let Some(source) = cards.get(i) else { return cards };
    let (pointer, held, released) = ctx.input(|input| {
        let p = &input.pointer;
        (p.interact_pos(), p.primary_down(), p.primary_released())
    });
    if drag.work != work || layout.get(i).locked || !(held || released) {
        return cards;
    }
    let pointer = pointer.unwrap_or(drag.last);
    if !drag.moving(i) && pointer.distance(drag.start) < 2. {
        if held {
            app.overlay_drag = Some(drag);
        }
        return cards;
    }
    drag.update(pointer, now);
    let swap = cards.iter().find_map(|(other, r)| {
        (i != other && !layout.get(other).locked && central(r, pointer, drag.speed))
            .then_some(other)
    });
    let cursor = snap(pointer - drag.grab, work, source.size());
    let plan = cards.plan(layout, work, i, cursor, swap);
    if released {
        plan.save(layout, work);
        ctx.request_repaint();
        if animate && cards.iter().any(|(j, r)| j != i && plan.get(j) != Some(r)) {
            let motion = Motion { at: now, start: cards, target: plan, work, moved: i };
            ctx.data_mut(|d| d.insert_temp(id, motion));
            return motion.sample(now, ctx);
        }
        return plan;
    }
    if drag.swap != swap || !drag.moving(i) {
        drag.since = now;
    }
    drag.swap = swap;
    drag.preview = Cards::default();
    for (j, r) in plan.iter() {
        if j == i || Some(r) != cards.get(j) {
            drag.preview.set(j, r);
        }
    }
    cards.set(i, cursor);
    app.overlay_drag = Some(drag);
    cards
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_zoom_level_fits_including_mixed_scales_dpi_and_resolution_changes() {
        let mut layout = OverlayLayout::default();
        for (physical, dpi) in [
            (vec2(800., 520.), 2.),
            (vec2(1024., 768.), 1.75),
            (vec2(1280., 960.), 1.),
            (vec2(1920., 1080.), 1.),
            (vec2(1920., 1080.), 1.25),
            (vec2(2560., 1440.), 1.5),
            (vec2(3840., 2160.), 2.),
        ] {
            let screen = Rect::from_min_size(pos2(0., 0.), physical / dpi);
            for percent in 70_u8..=140 {
                for mixed in [true, false] {
                    for i in 0..ALL {
                        let card = layout.edit(i);
                        card.x = Some(if i < 3 { 0. } else { 1. });
                        card.y = Some(if i == 2 || i == 4 { 0.39249 } else { 0. });
                        card.scale =
                            f32::from(if mixed && i % 2 == 0 { 210 - percent } else { percent });
                    }
                    for hidden in [false, true] {
                        layout.audio.hidden = hidden;
                        layout.toolbar.position = if hidden { "bottom" } else { "top" }.into();
                        let Geometry { work, bar_pos, factors } =
                            geometry(&layout, screen).unwrap();
                        let bar = Rect::from_min_size(bar_pos, vec2(544., 56.) * factors[0]);
                        let cards = Cards::restore(&layout, work, factors);
                        assert_eq!(cards.iter().count(), if hidden { 3 } else { 4 });
                        for (i, r) in cards.iter() {
                            assert!(work.expand(0.01).contains_rect(r));
                            assert!(!bar.intersects(r));
                            assert!(
                                cards
                                    .iter()
                                    .all(|(j, s)| i == j || !r.expand(GAP - 0.02).intersects(s)),
                                "{percent}% mixed={mixed} dpi={dpi} {cards:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_fast_pass_shrinks_the_swap_target_until_the_pointer_settles() {
        let b = Rect::from_min_size(pos2(24., 48.), vec2(372., 274.));
        let p = b.center() + vec2(77., 0.);
        let mut drag = Drag::new(1, Pos2::ZERO, Pos2::ZERO, b, 0.);
        drag.update(p, 0.03);
        assert!(central(b, b.center(), drag.speed));
        assert!(!central(b, p, drag.speed));
        drag.update(p, 0.20);
        assert!(central(b, p, drag.speed));
        assert!(!central(b, b.left_center(), drag.speed));
    }

    #[test]
    fn old_positions_and_all_drops_fit_the_work_area_at_different_scales() {
        let mut layout = OverlayLayout::default();
        layout.audio.locked = true;
        for i in ORDER {
            let card = layout.edit(i);
            card.x = Some(0.5);
            card.y = Some(0.5);
        }
        for (size, scale) in
            [(vec2(760., 570.), 1.), (vec2(1100., 790.), 1.4), (vec2(1824., 942.), 1.29)]
        {
            let work = Rect::from_min_size(pos2(48., 113.), size);
            let original = Cards::restore(&layout, work, [scale; ALL]);
            for i in [1, 3, 4] {
                for (j, dst) in original.iter() {
                    let cursor = snap(dst.center(), work, original.get(i).unwrap().size());
                    let swap = (i != j && !layout.get(j).locked).then_some(j);
                    let plan = original.plan(&layout, work, i, cursor, swap);
                    assert_eq!(plan.get(2), original.get(2));
                    for (a, r) in plan.iter() {
                        assert!(work.expand(0.01).contains_rect(r));
                        assert!(
                            plan.iter().all(|(b, s)| a == b || !r.expand(GAP - 0.02).intersects(s))
                        );
                    }
                }
            }
        }
    }
}
