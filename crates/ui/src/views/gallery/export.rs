//! Local export controls shared by the panel and overlay. Reuse the paused
//! texture to preview the crop. No second decoder or background transcode.
use super::{ClipPlayer, Colors, Edit, Playback, Soundtrack};
use crate::locale::tr;
use egui::{Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

const PORTRAIT: f32 = 9.0 / 16.0;

fn crop(frame: Rect, percent: u8) -> Rect {
    let view = vec2(
        frame.width().min(frame.height() * PORTRAIT),
        frame.height().min(frame.width() / PORTRAIT),
    );
    let offset = (frame.size() - view) * (f32::from(percent.min(100)) / 100.);
    Rect::from_min_size(frame.min + offset, view)
}

fn focus_at(frame: Rect, at: egui::Pos2) -> Option<u8> {
    let rect = crop(frame, 0);
    let travel = frame.size() - rect.size();
    let delta = at - rect.center();
    let (dist, span) = if travel.x >= travel.y { (delta.x, travel.x) } else { (delta.y, travel.y) };
    if span < 0.5 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pos = (100. * (dist / span).clamp(0., 1.)).round() as u8;
    Some(pos)
}

pub(super) fn crop_overlay(ui: &Ui, frame: Rect, position: &mut u8, c: Colors) {
    // Video remains unmirrored. Convert only horizontal crop coordinates.
    let reflect = crate::locale::rtl(ui.ctx()) && frame.width() > frame.height() * PORTRAIT;
    let map = |percent: u8| if reflect { 100_u8.saturating_sub(percent) } else { percent };
    let drag = ui
        .interact(frame, ui.scope_id().with("export-focus"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text(tr(ui, "Перетащите рамку на нужную часть кадра"));
    // Preserve the point under the pointer even when the frame is picked up
    // at its edge. A click outside the selection centers it on the new point.
    let offset_id = drag.id.with("grab-offset");
    if drag.drag_started() {
        let selected = crop(frame, map(*position));
        let offset = ui
            .input(|i| i.pointer.press_origin())
            .filter(|p| selected.contains(*p))
            .map_or(egui::Vec2::ZERO, |p| p - selected.center());
        ui.data_mut(|d| d.insert_temp(offset_id, offset));
    }
    if (drag.dragged() || drag.drag_stopped() || drag.clicked())
        && let Some(at) = drag.interact_pointer_pos()
    {
        let offset = if drag.clicked() {
            egui::Vec2::ZERO
        } else {
            ui.data(|d| d.get_temp::<egui::Vec2>(offset_id)).unwrap_or_default()
        };
        if let Some(value) = focus_at(frame, at - offset) {
            *position = map(value);
        }
    }
    if drag.drag_stopped() {
        ui.data_mut(|d| d.remove::<egui::Vec2>(offset_id));
    }
    let selected = crop(frame, map(*position));
    let painter = ui.painter_at(frame);
    let shade = Color32::from_black_alpha(162);
    for mask in [
        Rect::from_min_max(frame.min, pos2(selected.left(), frame.bottom())),
        Rect::from_min_max(pos2(selected.right(), frame.top()), frame.max),
        Rect::from_min_max(frame.min, pos2(frame.right(), selected.top())),
        Rect::from_min_max(pos2(frame.left(), selected.bottom()), frame.max),
    ] {
        if mask.is_positive() {
            painter.rect_filled(mask, 0., shade);
        }
    }
    painter.rect_stroke(selected, 2., Stroke::new(2., c.accent), StrokeKind::Inside);
    if drag.hovered() || drag.dragged() {
        let guide = Stroke::new(1., Color32::from_white_alpha(96));
        for fraction in [1. / 3., 2. / 3.] {
            painter.vline(
                selected.width().mul_add(fraction, selected.left()),
                selected.y_range(),
                guide,
            );
            painter.hline(
                selected.x_range(),
                selected.height().mul_add(fraction, selected.top()),
                guide,
            );
        }
    }
}

fn initial(p: &Playback) -> Edit {
    let audio = if p.muted || p.volume <= 0. || p.track >= p.tracks {
        Soundtrack::Silent
    } else {
        Soundtrack::Track(p.track)
    };
    Edit { limit_mb: None, audio, portrait: None, at_frames: [false; 2] }
}

fn caption(sound: Soundtrack, p: &Playback) -> String {
    match sound {
        Soundtrack::Silent => "Без звука".to_owned(),
        Soundtrack::Track(n) => super::inspect::track_name(p, n),
        Soundtrack::Mix(_) => "Микшер".to_owned(),
    }
}

fn level_row(ui: &mut Ui, name: &str, value: &mut u8) {
    ui.horizontal(|ui| {
        ui.spacing_mut().interact_size.y = 26.;
        ui.add_sized([96., 26.], egui::Label::new(tr(ui, name)).halign(egui::Align::Min));
        ui.spacing_mut().slider_width = (ui.available_width() - 74.).clamp(70., 440.);
        ui.add(egui::Slider::new(value, 0..=100).suffix(" %").trailing_fill(true));
    });
}

fn mix_from_selected(sound: Soundtrack) -> Soundtrack {
    let mut values = [0; 4];
    if let Soundtrack::Track(id) = sound
        && let Ok(index) = usize::try_from(id)
        && let Some(current) = values.get_mut(index)
    {
        *current = 100;
    }
    Soundtrack::Mix(values)
}

fn audio_options(ui: &mut Ui, sound: &mut Soundtrack, p: &Playback, c: Colors) {
    let tracks = p.tracks;
    if tracks == 0 {
        ui.weak(tr(ui, "В исходном файле нет звука"));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = 28.;
        ui.label(tr(ui, "Звук"));
        egui::ComboBox::from_id_salt("share-track")
            .width(134.)
            .selected_text(tr(ui, caption(*sound, p)))
            .show_ui(ui, |ui| {
                ui.selectable_value(sound, Soundtrack::Silent, tr(ui, "Без звука"));
                for idx in 0..tracks {
                    let track = Soundtrack::Track(idx);
                    ui.selectable_value(sound, track, tr(ui, caption(track, p)));
                }
            });
        let is_mix = matches!(sound, Soundtrack::Mix(_));
        if is_mix {
            if ui
                .button(tr(ui, "Сбросить"))
                .on_hover_text(tr(ui, "Оставить только выбранный в плеере звук"))
                .clicked()
            {
                *sound = mix_from_selected(initial(p).audio);
            }
        } else if ui.selectable_label(false, tr(ui, "Микшер")).clicked() {
            *sound = mix_from_selected(*sound);
        }
    });
    let Soundtrack::Mix(levels) = sound else {
        return;
    };
    let count = usize::try_from(tracks.min(4)).unwrap_or(0);
    for (idx, level) in levels.iter_mut().take(count).enumerate() {
        ui.add_space(2.);
        level_row(ui, &super::inspect::track_name(p, u32::try_from(idx).unwrap_or(0)), level);
    }
    if tracks > 4 {
        ui.weak(tr(ui, "В микшере доступны первые четыре дорожки."));
    }
    let caution = levels[0] != 0 && levels[1..].iter().any(|&v| v > 0);
    let note = if caution {
        "Если первая дорожка содержит общий микс, уберите её до 0%, чтобы избежать двойного звука."
    } else {
        "Уровни применяются при экспорте. Дорожки с уровнем 0% не войдут в файл."
    };
    ui.label(egui::RichText::new(tr(ui, note)).size(13.).color(if caution {
        c.accent
    } else {
        c.sub
    }));
}

pub(super) fn options(ui: &mut Ui, player: &mut ClipPlayer, p: &Playback, c: Colors) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().button_padding = vec2(10., 6.);
        if ui.selectable_label(player.share.is_none(), tr(ui, "Быстрая копия")).clicked()
        {
            player.share = None;
        }
        let exact = player.share.is_some_and(|e| e.limit_mb.is_none());
        let discord = player.share.is_some_and(|e| e.limit_mb.is_some());
        if ui.selectable_label(exact, tr(ui, "Точная обрезка")).clicked() {
            player.share.get_or_insert_with(|| initial(p)).limit_mb = None;
        }
        if ui.selectable_label(discord, tr(ui, "Для Discord")).clicked() && !discord {
            player.share.get_or_insert_with(|| initial(p)).limit_mb = Some(10);
        }
    });
    ui.add_space(8.);
    let Some(edit) = player.share.as_mut() else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = 28.;
        ui.spacing_mut().button_padding = vec2(9., 4.);
        if let Some(limit) = &mut edit.limit_mb {
            ui.label(tr(ui, "Лимит"));
            ui.add(egui::DragValue::new(limit).range(1..=500).suffix(tr(ui, " МБ")));
            ui.add_space(6.);
        }
        if ui.selectable_label(edit.portrait.is_none(), tr(ui, "Весь кадр")).clicked() {
            edit.portrait = None;
        }
        if ui.selectable_label(edit.portrait.is_some(), tr(ui, "Вертикально 9:16")).clicked()
        {
            edit.portrait.get_or_insert(50);
        }
    });
    if let Some(focus) = &mut edit.portrait {
        ui.add_space(4.);
        level_row(ui, "Положение", focus);
    }
    ui.add_space(6.);
    audio_options(ui, &mut edit.audio, p, c);
    ui.add_space(6.);
    let details = if edit.limit_mb.is_some() {
        "Лимит действует на весь MP4. VOID ничего не отправляет в Discord."
    } else {
        "MP4 с перекодированием. Начальная граница входит в клип, конечная не входит."
    };
    ui.label(egui::RichText::new(tr(ui, details)).size(13.).color(c.sub));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_is_inside_the_image_and_roundtrips_the_focus_point() {
        for (w, h) in [(1920., 1080.), (640., 480.), (430., 1000.), (1080., 1920.)] {
            let frame = Rect::from_min_size(pos2(19., 91.), vec2(w, h));
            for percent in 0..=100 {
                let view = crop(frame, percent);
                assert!(frame.expand(0.01).contains_rect(view));
                assert!((view.width() / view.height() - PORTRAIT).abs() < 0.001);
                if (w / h - PORTRAIT).abs() < f32::EPSILON {
                    assert_eq!(focus_at(frame, view.center()), None);
                } else {
                    assert_eq!(focus_at(frame, view.center()), Some(percent));
                }
            }
        }
    }

    #[test]
    fn mix_preserves_the_only_selected_track_without_unmuting_the_rest() {
        assert_eq!(mix_from_selected(Soundtrack::Track(1)), Soundtrack::Mix([0, 100, 0, 0]));
        assert_eq!(mix_from_selected(Soundtrack::Silent), Soundtrack::Mix([0; 4]));
        assert!(!mix_from_selected(Soundtrack::Track(5)).valid());
    }

    #[test]
    fn dragging_the_edge_keeps_the_grab_point_and_clamps_the_selection() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        let ctx = egui::Context::default();
        let frame = Rect::from_min_size(pos2(15., 60.), vec2(640., 360.));
        let anchor = crop(frame, 50).left_center() + vec2(7., 0.);
        let mut position = 50;
        let mut draw = |events| {
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(700., 540.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    crop_overlay(ui, frame, &mut position, crate::theme::colors("glass", "violet"));
                },
            );
            output.drop_without_applying_deltas();
            position
        };
        let press = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(draw(vec![]), 50);
        draw(vec![Event::PointerMoved(anchor)]);
        draw(vec![press(anchor, true)]);
        let travel = frame.width() - crop(frame, 50).width();
        assert_eq!(draw(vec![Event::PointerMoved(anchor + vec2(travel * 0.1, 0.))]), 60);
        let outside = frame.right_center() + vec2(8., 0.);
        assert_eq!(draw(vec![Event::PointerMoved(outside)]), 100);
        assert_eq!(draw(vec![press(outside, false)]), 100);
        let click = frame.center();
        draw(vec![Event::PointerMoved(click)]);
        draw(vec![press(click, true)]);
        assert_eq!(draw(vec![press(click, false)]), 50);
    }
}
