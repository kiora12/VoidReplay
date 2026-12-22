//! Strings are keyed by the original Russian UI copy. Keep native messages
//! in logical order. Only egui needs visual run ordering.
use egui::{Context, Event, Rect, Shape};
use std::sync::Arc;
use unicode_bidi::{BidiInfo, Level};

use void_core::locale::Language;
pub(crate) fn language(ctx: &Context) -> Language {
    ctx.data(|d| d.get_temp(egui::Id::unique("void.locale")).unwrap_or_default())
}
pub(crate) fn set(ctx: &Context, lang: &str) {
    let next = Language::from_code(lang);
    if next != language(ctx) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("void.locale"), next));
        ctx.request_repaint();
    }
}
pub(crate) fn rtl(ctx: &Context) -> bool {
    language(ctx).rtl()
}
// epaint 0.38 shapes by font face. A face that covers both Persian and Latin
// otherwise becomes a single RTL run, turning e.g. "PgDn" into "nDgP".
// Give HarfRust logical text in visual run order. It joins the letters itself.
fn section(job: &mut egui::text::LayoutJob, text: &str, format: &egui::TextFormat) {
    use egui::text::{ByteIndex, LayoutSection};
    if text.is_empty() {
        return;
    }
    let start = job.text.len();
    job.text.push_str(text);
    job.sections
        .push(LayoutSection::new(ByteIndex(start)..ByteIndex(job.text.len()), format.clone()));
}

fn append_line(job: &mut egui::text::LayoutJob, line: &str, format: &egui::TextFormat) {
    let bidi = BidiInfo::new(line, Some(Level::rtl()));
    let Some(para) = bidi.paragraphs.first() else { return };
    let (levels, runs) = bidi.visual_runs(para, para.range.clone());
    for range in runs {
        let rtl = levels.get(range.start).is_some_and(Level::is_rtl);
        let Some(run) = line.get(range) else { continue };
        if rtl && !run.contains(|c: char| c.is_alphabetic()) {
            let mirrored: String = run
                .chars()
                .rev()
                .map(|c| match c {
                    '(' => ')',
                    ')' => '(',
                    '[' => ']',
                    ']' => '[',
                    _ => c,
                })
                .collect();
            section(job, &mirrored, format);
        } else if !rtl && run.contains(|c: char| matches!(c,'۰'..='۹'|'٠'..='٩')) {
            // Arabic-script numerals have LTR order even in an RTL paragraph.
            for c in run.chars() {
                section(job, c.encode_utf8(&mut [0; 4]), format);
            }
        } else {
            section(job, run, format);
        }
    }
}

// Egui normally elides at the visual right edge. For Persian, keep the
// logical beginning and let the bidi pass place the ellipsis on the left.
fn elide(line: &str, limit: f32, width: impl Fn(&str) -> f32) -> String {
    if width("…") > limit {
        return String::new();
    }
    let ends = line.char_indices().map(|(index, _)| index).collect::<Vec<_>>();
    let fit = ends.partition_point(|&end| {
        let prefix = line.get(..end).unwrap_or_default();
        width(&format!("{prefix}…")) <= limit
    });
    let end = ends.get(fit.saturating_sub(1)).copied().unwrap_or_default();
    let prefix = line.get(..end).unwrap_or_default().trim_end();
    format!("{prefix}…")
}

fn shape_caption(ui: &egui::Ui, galley: &egui::Galley) -> Option<Arc<egui::Galley>> {
    let source = &galley.job;
    let [base] = source.sections.as_slice() else { return None };
    let mut job = egui::text::LayoutJob {
        halign: egui::Align::RIGHT,
        first_row_min_height: source.first_row_min_height,
        ..Default::default()
    };
    let mut start = true;
    let mut push = |line: &str| {
        if !start {
            section(&mut job, "\n", &base.format);
        }
        append_line(&mut job, line, &base.format);
        start = false;
    };
    for para in source.text.split('\n') {
        if galley.rows.len() == 1 && !galley.elided || !source.wrap.max_width.is_finite() {
            push(para);
            continue;
        }
        // Break the logical paragraph first. Reordering the whole paragraph
        // before a soft wrap puts the end of the sentence on the first row.
        let width = |s: &str| {
            ui.painter()
                .layout_no_wrap(s.to_owned(), base.format.font_id.clone(), base.format.color)
                .size()
                .x
        };
        if source.wrap.max_rows == 1 {
            push(&elide(para, source.wrap.max_width, width));
            break;
        }
        let mut line = String::new();
        let mut used = 0.;
        let space = width(" ");
        for word in para.split_whitespace() {
            let w = width(word);
            if !line.is_empty() && used + space + w > source.wrap.max_width {
                push(&line);
                line.clear();
                used = 0.;
            }
            if !line.is_empty() {
                line.push(' ');
                used += space;
            }
            line.push_str(word);
            used += w;
        }
        push(&line);
    }
    if job.text.is_empty() {
        return None;
    }
    Some(ui.painter().layout_job(job))
}

fn bidi_labels(ui: &egui::Ui) {
    let ctx = ui.ctx();
    let mut layers = ctx.memory(|m| m.layer_ids().collect::<Vec<_>>());
    if !layers.contains(&ui.layer_id()) {
        layers.push(ui.layer_id());
    }
    for id in layers {
        // Never acquire the font lock while holding the graphics lock.
        let labels = ctx.graphics(|graphics| {
            let mut labels = Vec::new();
            if let Some(list) = graphics.get(id) {
                for (n, item) in list.all_entries().enumerate() {
                    if let Shape::Text(t) = &item.shape
                        && t.galley.text().contains(|c: char| matches!(c, '\u{0600}'..='\u{06ff}'))
                    {
                        labels.push((egui::layers::ShapeIdx(n), Arc::clone(&t.galley)));
                    }
                }
            }
            labels
        });
        for (n, old) in labels {
            let Some(new) = shape_caption(ui, &old) else { continue };
            ctx.graphics_mut(|graphics| {
                if let Some(list) = graphics.get_mut(id) {
                    list.mutate_shape(n, |item| {
                        if let Shape::Text(t) = &mut item.shape {
                            t.pos.x += old.rect.min.x - new.rect.min.x;
                            t.galley = new;
                        }
                    });
                }
            });
        }
    }
}

pub(crate) fn display(ctx: &Context, text: &str) -> String {
    language(ctx).text(text).into_owned()
}
pub(crate) fn tr(ui: &egui::Ui, text: impl AsRef<str>) -> String {
    display(ui.ctx(), text.as_ref())
}
pub(crate) fn flip(mut r: Rect, sum: f32) -> Rect {
    (r.min.x, r.max.x) = (sum - r.max.x, sum - r.min.x);
    r
}

fn edit_area(viewport: egui::ViewportId) -> egui::Id {
    viewport.0.with("void-ltr-edit")
}

/// A Latin game title or numeric date remains an LTR input inside an RTL
/// layout. Cancel the outer reflection *within* this field for text, the
/// selection, caret, IME candidate popup and click positions as a unit.
pub(crate) fn search_edit(
    ui: &mut egui::Ui,
    rect: Rect,
    query: &mut String,
    draw: impl FnOnce(&mut egui::Ui, &mut String) -> egui::Response,
) -> egui::Response {
    if !rtl(ui.ctx()) {
        return draw(ui, query);
    }
    let layer = ui.layer_id();
    let start = ui.ctx().graphics_mut(|g| g.entry(layer).next_idx());
    let response = draw(ui, query);
    let first = query.chars().find(|c| c.is_alphanumeric());
    if first.is_none_or(|c| {
        matches!(
            unicode_bidi::bidi_class(c),
            unicode_bidi::BidiClass::R | unicode_bidi::BidiClass::AL
        )
    }) {
        return response;
    }
    let sum = rect.center().x * 2.;
    ui.ctx().graphics_mut(|g| {
        let list = g.entry(layer);
        for i in start.0..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                s.clip_rect = flip(s.clip_rect, sum).intersect(ui.clip_rect());
                mirror(&mut s.shape, sum);
            });
        }
    });
    let global = ui.ctx().layer_transform_to_global(layer).unwrap_or_default() * rect;
    if response.has_focus() {
        ui.output_mut(|out| {
            if let Some(ime) = &mut out.ime {
                ime.cursor_rect = flip(ime.cursor_rect, global.center().x * 2.);
            }
        });
    }
    let id = edit_area(ui.ctx().viewport_id());
    ui.data_mut(|d| d.insert_temp(id, (global, layer)));
    response
}

fn mirror(shape: &mut Shape, sum: f32) {
    let point = |p: &mut egui::Pos2| p.x = sum - p.x;
    match shape {
        Shape::Noop => {}
        Shape::Vec(v) => v.iter_mut().for_each(|s| mirror(s, sum)),
        Shape::Circle(c) => point(&mut c.center),
        Shape::Ellipse(e) => point(&mut e.center),
        Shape::LineSegment { points, .. } => points.iter_mut().for_each(point),
        Shape::Path(p) => p.points.iter_mut().for_each(point),
        Shape::Band(b) => {
            for p in &mut b.points {
                p.x = sum - p.x;
            }
            b.points.reverse();
            b.angle = -b.angle;
        }
        Shape::Rect(r) => {
            r.rect = flip(r.rect, sum);
            let c = &mut r.corner_radius;
            std::mem::swap(&mut c.nw, &mut c.ne);
            std::mem::swap(&mut c.sw, &mut c.se);
        }
        Shape::Text(t) => {
            t.pos.x = t.galley.rect.center().x.mul_add(-2., sum - t.pos.x);
        }
        Shape::Mesh(m) => {
            let m = Arc::make_mut(m);
            if m.texture_id == egui::TextureId::Managed(0) {
                for v in &mut m.vertices {
                    point(&mut v.pos);
                }
                for tri in m.indices.as_chunks_mut::<3>().0 {
                    tri.swap(0, 2);
                }
            } else {
                // Move thumbnails and video without reflecting their pixels.
                let dx = m.calc_bounds().center().x.mul_add(-2., sum);
                for v in &mut m.vertices {
                    v.pos.x += dx;
                }
            }
        }
        Shape::QuadraticBezier(b) => b.points.iter_mut().for_each(point),
        Shape::CubicBezier(b) => b.points.iter_mut().for_each(point),
        Shape::Callback(c) => c.rect = flip(c.rect, sum),
        Shape::Clear(r) => *r = flip(*r, sum),
    }
}
#[derive(Debug, Default)]
pub(crate) struct Localize {
    // At output_hook egui has already popped the active viewport. Keep the
    // correct reflection axis for the overlay even when the main HWND is hidden.
    axes: std::collections::HashMap<egui::ViewportId, f32>,
    passes: Vec<f32>,
}
impl egui::Plugin for Localize {
    fn debug_name(&self) -> &'static str {
        "Void locale"
    }
    fn input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        if !rtl(ctx) {
            return;
        }
        let Some(sum) = input
            .screen_rect
            .map(|r| r.center().x * 2.)
            .or_else(|| self.axes.get(&input.viewport_id).copied())
        else {
            return;
        };
        let field = ctx.data(|d| d.get_temp::<(Rect, egui::LayerId)>(edit_area(input.viewport_id)));
        for e in &mut input.events {
            match e {
                Event::PointerMoved(p)
                | Event::PointerButton { pos: p, .. }
                | Event::Touch { pos: p, .. } => {
                    p.x = sum - p.x;
                    if let Some((rect, layer)) = field
                        && rect.contains(*p)
                        && ctx.layer_id_at(*p).is_none_or(|id| id == layer)
                    {
                        p.x = rect.center().x.mul_add(2., -p.x);
                    }
                }
                Event::MouseMoved(d) => d.x = -d.x,
                _ => {}
            }
        }
    }
    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx();
        let id = edit_area(ctx.viewport_id());
        ctx.data_mut(|d| d.remove::<(Rect, egui::LayerId)>(id));
        let sum = ctx.content_rect().center().x * 2.;
        self.axes.insert(ctx.viewport_id(), sum);
        self.passes.push(sum);
    }
    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        if rtl(ui.ctx()) {
            bidi_labels(ui);
        }
    }
    fn output_hook(&mut self, ctx: &Context, out: &mut egui::FullOutput) {
        let Some(sum) = self.passes.pop() else { return };
        if !rtl(ctx) {
            return;
        }
        for item in &mut out.shapes {
            item.clip_rect = flip(item.clip_rect, sum);
            mirror(&mut item.shape, sum);
        }
        if let Some(ime) = &mut out.platform_output.ime {
            ime.rect = flip(ime.rect, sum);
            ime.cursor_rect = flip(ime.cursor_rect, sum);
        }
    }
}

#[cfg(test)]
mod tests;
