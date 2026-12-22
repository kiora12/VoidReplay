//! Appearance preferences for the native panel. All controls commit through
//! `UpdateSettings`; only the host knows whether display sharing took effect.
use crate::locale::tr;
use egui::{
    Align, Align2, Color32 as C, ComboBox, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};

use crate::{
    UiCommand, UiState,
    design::{Action, Kind, card, glass, hit, label, toggle},
    icons::icon,
    theme::{self, ACCENTS, Colors, INK, LIVE, THEMES},
};

fn row(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover()).0
}

fn heading(ui: &mut Ui, title: &str, c: Colors) {
    let r = row(ui, 21.);
    label(ui, r.left_center() + vec2(2., 0.), Align2::LEFT_CENTER, title, 17., true, c.fg);
}

fn divider(ui: &mut Ui, c: Colors) {
    let r = row(ui, 1.);
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1., c.line));
}

fn sample(ui: &Ui, r: Rect, id: &str, accent: &str) {
    let p = ui.painter();
    let ink = if id == "light" { INK } else { C::WHITE };
    let radius = if id == "minimal" { 2 } else { 6 };
    let base = match id {
        "oled" => C::BLACK,
        "light" => C::from_rgb(229, 233, 244),
        "minimal" => C::from_rgb(36, 38, 44),
        _ => C::from_rgb(25, 25, 32),
    };
    if id == "glass" {
        // Draw a tiny live preview without textures or a second rendering pass.
        glass(ui, r, C::from_rgb(13, 77, 115), C::from_rgb(133, 112, 196), radius);
    } else {
        p.rect_filled(r, radius, base);
    }
    let edge = Stroke::new(1., ink.gamma_multiply(0.075));
    p.rect_stroke(r, radius, edge, StrokeKind::Inside);
    let panel = Rect::from_min_max(
        r.min + vec2(r.width() * 0.27, r.height() * 0.12),
        r.max - vec2(r.width() * 0.09, r.height() * 0.12),
    );
    let layer = match id {
        "glass" => C::from_white_alpha(43),
        "light" => C::WHITE,
        _ => C::from_white_alpha(13),
    };
    p.rect(panel, radius, layer, edge, StrokeKind::Inside);
    let stripe = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_min_size(r.min + vec2(r.width() * x, y), vec2(r.width() * w, h))
    };
    p.rect_filled(stripe(0.36, 23., 0.4, 4.), 1, ink.gamma_multiply(0.22));
    p.rect_filled(stripe(0.36, 23., 0.24, 4.), 1, ink.gamma_multiply(0.6));
    p.rect_filled(stripe(0.34, 37., 0.28, 10.), 3, theme::colors(id, accent).accent);
}

fn themes(ui: &mut Ui, c: Colors, theme: &mut String, accent: &str) -> bool {
    let r = row(ui, 110.);
    let gap = if r.width() < 620. { 7. } else { 12. };
    let stride = (r.width() + gap) / f32::from(u16::try_from(THEMES.len()).unwrap_or(u16::MAX));
    let mut changed = false;
    for (i, &(id, title)) in (0_u16..).zip(THEMES) {
        let tile = Rect::from_min_size(
            r.min + vec2(f32::from(i) * stride, 0.),
            vec2(stride - gap, r.height()),
        );
        let response = hit(ui, tile, ("theme", id), true);
        let active = theme == id || (theme == "obsidian" && id == "oled");
        let (fill, edge, fg) = if active {
            (c.accent.gamma_multiply(0.11), c.accent, c.accent)
        } else if response.hovered() {
            (c.accent.gamma_multiply(0.07), c.accent.gamma_multiply(0.6), c.fg)
        } else {
            (c.fg.gamma_multiply(0.045), c.line, c.fg)
        };
        ui.painter().rect(tile, 11, fill, Stroke::new(1., edge), StrokeKind::Inside);
        sample(
            ui,
            Rect::from_min_size(tile.min + vec2(8., 9.), vec2(tile.width() - 16., 64.)),
            id,
            accent,
        );
        label(
            ui,
            tile.center_bottom() - vec2(0., 20.),
            Align2::CENTER_CENTER,
            title,
            13.,
            true,
            fg,
        );
        if response.clicked() && !active {
            id.clone_into(theme);
            changed = true;
        }
    }
    changed
}

fn accents(ui: &mut Ui, c: Colors, value: &mut String) -> bool {
    let r = row(ui, 37.);
    label(ui, r.left_center(), Align2::LEFT_CENTER, "Цвет акцента", 14., true, c.fg);
    let mut changed = false;
    for (i, &(id, title, color)) in (0_u16..).zip(ACCENTS.iter().rev()) {
        let center = r.right_center() - vec2(f32::from(i).mul_add(39., 18.), 0.);
        let bounds = Rect::from_center_size(center, vec2(36., 36.));
        let response = hit(ui, bounds, ("swatch", id), true).on_hover_text(tr(ui, title));
        let active = theme::accent_color(value) == color;
        let edge = if c.fg == INK { theme::mix(color, INK, 0.38) } else { color };
        ui.painter().circle(center, 13., color, Stroke::new(1., c.line));
        if active || response.hovered() {
            ui.painter().circle_stroke(
                center,
                16.5,
                Stroke::new(if active { 2. } else { 1. }, edge),
            );
        }
        if response.clicked() && !active {
            id.clone_into(value);
            changed = true;
        }
    }
    changed
}

fn right_edge(ui: &mut Ui, r: Rect, width: f32, title: &str) -> Ui {
    let area = Rect::from_min_max(pos2(r.right() - width, r.top()), r.max);
    ui.new_child(
        UiBuilder::new().id_salt(title).max_rect(area).layout(Layout::left_to_right(Align::Center)),
    )
}

fn select<const N: usize>(
    ui: &mut Ui,
    c: Colors,
    title: &str,
    value: &mut String,
    options: [(&str, &str); N],
) -> bool {
    let r = row(ui, 38.);
    label(ui, r.left_center(), Align2::LEFT_CENTER, title, 14., true, c.fg);
    let width = (r.width() * 0.4).clamp(206., 265.);
    let mut field = right_edge(ui, r, width, title);
    field.spacing_mut().interact_size.y = 37.;
    let selected = options
        .iter()
        .find(|(id, _)| value == *id)
        .or_else(|| options.first())
        .map_or("", |(_, title)| *title);
    let mut changed = false;
    ComboBox::from_id_salt("choice")
        .width(width)
        .selected_text(RichText::new(tr(ui, selected)).size(14.))
        .show_ui(&mut field, |ui| {
            for (id, text) in options {
                if ui.selectable_label(value == id, tr(ui, text)).clicked() && value != id {
                    id.clone_into(value);
                    changed = true;
                }
            }
        });
    changed
}

fn switch(ui: &mut Ui, c: Colors, r: Rect, title: &str, value: &mut bool) -> bool {
    let bounds = label(ui, r.left_center(), Align2::LEFT_CENTER, title, 14., true, c.fg);
    let text = hit(ui, bounds.expand(3.), ("switch", title), true);
    let mut field = right_edge(ui, r, 42., title);
    if toggle(&mut field, value, c.accent) {
        return true;
    }
    if text.clicked() {
        *value = !*value;
        return true;
    }
    false
}

fn share_hint(ui: &mut Ui, c: Colors, state: &UiState, requested: bool) {
    let monitor = state.live.as_ref().is_some_and(|s| s.source.starts_with("m:"));
    let (text, color) = match (requested, state.sharing_active, monitor) {
        (true, false, true) => (
            "Окна VOID скрыты при полноэкранном захвате через DXGI и до завершения проверки фильтра.",
            c.accent,
        ),
        (true, false, false) => {
            ("Проверяем видимость окон VOID. В Discord выберите показ всего экрана.", c.sub)
        }
        (true, true, _) => (
            "Видны панель, оверлей, плеер и уведомления. В Discord выберите показ всего экрана.",
            if c.fg == INK { c.accent } else { LIVE },
        ),
        (false, true, _) => ("Изменение ещё не применено.", c.accent),
        (false, false, _) => ("Все окна VOID скрыты на снимках экрана и в трансляциях.", c.sub),
    };
    ui.add(egui::Label::new(RichText::new(tr(ui, text)).size(13.).color(color)).wrap());
}

const REPLAY: [(&str, &str); 2] = [("replay", "Включить повтор"), ("clip", "Сохранить клип")];
const RECORD: [(&str, &str); 3] = [
    ("record", "Начать или завершить запись"),
    ("pause", "Пауза и продолжение"),
    ("mark", "Добавить метку"),
];

/// Missing actions from older profiles are appended to their own group.
/// Duplicate or unrecognised entries never produce extra controls.
fn group<const N: usize>(
    ui: &mut Ui,
    c: Colors,
    heading: &str,
    mut items: [(&'static str, &'static str); N],
    order: &[String],
) -> ([&'static str; N], bool) {
    items.sort_by_key(|(id, _)| order.iter().position(|s| s == *id).unwrap_or(usize::MAX));
    let header = row(ui, 24.);
    label(ui, header.left_center(), Align2::LEFT_CENTER, heading, 13., true, c.sub);
    let mut moved = None;
    for (index, &(id, title)) in items.iter().enumerate() {
        let r = row(ui, 31.);
        label(ui, r.left_center(), Align2::LEFT_CENTER, title, 14., true, c.fg);
        for (glyph, hint, left, other) in [
            ("up", "Выше", 51., index.checked_sub(1)),
            ("down", "Ниже", 15., (index + 1 < N).then_some(index + 1)),
        ] {
            let b = Rect::from_center_size(r.right_center() - vec2(left, 0.), vec2(30., 30.));
            let response = hit(ui, b, ("shift", id, glyph), other.is_some());
            let edge = if response.hovered() && other.is_some() { c.accent } else { c.line };
            let fg = if other.is_some() { c.fg } else { c.sub.gamma_multiply(0.4) };
            ui.painter().rect(
                b,
                8,
                c.fg.gamma_multiply(0.026),
                Stroke::new(1., edge),
                StrokeKind::Inside,
            );
            icon(ui.painter(), b.center(), glyph, 16., fg);
            if let Some(other) = other
                && response.on_hover_text(tr(ui, hint)).clicked()
            {
                moved = Some((index, other));
            }
        }
    }
    if let Some((a, b)) = moved {
        items.swap(a, b);
    }
    (items.map(|(id, _)| id), moved.is_some())
}

fn widget_button(
    ui: &mut Ui,
    c: Colors,
    overlay: bool,
    keys: &[String],
    commands: &mut Vec<UiCommand>,
) {
    let editor = row(ui, 38.);
    let button = Rect::from_min_size(editor.min, vec2(278., 38.));
    if Action::new(if overlay { "Настроить виджеты" } else { "Открыть оверлей" }, "widgets")
        .key(keys.last().map_or("", String::as_str))
        .kind(Kind::Tinted)
        .draw(ui, button, c, "style-overlay")
        .on_hover_text(tr(ui, "В оверлее можно настроить каждый виджет"))
        .clicked()
    {
        commands.push(UiCommand::SetOverlay(true));
    }
}

fn indicator(ui: &mut Ui, c: Colors, cfg: &mut void_core::Settings) -> bool {
    let mut changed = false;
    heading(ui, "Мини-индикатор", c);
    card(ui, c, |ui| {
        let enabled = row(ui, 32.);
        changed |=
            switch(ui, c, enabled, "Показывать состояние захвата в игре", &mut cfg.indicator);
        if cfg.indicator {
            ui.horizontal_wrapped(|ui| {
                for (corner, name) in
                    ["Слева вверху", "Справа вверху", "Слева внизу", "Справа внизу"]
                        .into_iter()
                        .enumerate()
                {
                    changed |= ui
                        .selectable_value(
                            &mut cfg.indicator_corner,
                            u8::try_from(corner).unwrap_or(1),
                            tr(ui, name),
                        )
                        .changed();
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr(ui, "Непрозрачность"));
                changed |= ui
                    .add(egui::Slider::new(&mut cfg.indicator_opacity, 20..=100).suffix("%"))
                    .changed();
            });
            super::quality::hint(
                ui,
                c,
                "Зелёный — повтор, красный — запись, жёлтый — ожидание, серый — пауза. Черта в центре означает, что микрофон выключен.",
            );
        }
    });
    changed
}

pub fn render(ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let mut cfg = state.settings.clone();
    let c = theme::colors(&cfg.theme, &cfg.accent);
    heading(ui, "Стиль интерфейса", c);
    let mut changed = themes(ui, c, &mut cfg.theme, &cfg.accent);
    ui.add_space(8.);
    changed |=
        select(ui, c, "Язык / Language", &mut cfg.language, void_core::locale::Language::OPTIONS);
    ui.add_space(6.);
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 10.;
        changed |= accents(ui, c, &mut cfg.accent);
        divider(ui, c);
        changed |= select(
            ui,
            c,
            "Плотность",
            &mut cfg.layout,
            [("compact", "Компактная"), ("wide", "Свободная")],
        );
        divider(ui, c);
        let share = row(ui, 27.);
        changed |= switch(
            ui,
            c,
            share,
            "Показывать весь VOID на скриншотах и в Discord",
            &mut cfg.share_overlay,
        );
        share_hint(ui, c, state, cfg.share_overlay);
        divider(ui, c);
        let startup = row(ui, 31.);
        let mut autostart = state.autostart;
        if switch(ui, c, startup, "Запускать VOID в трее при входе в Windows", &mut autostart)
        {
            commands.push(UiCommand::SetAutostart(autostart));
        }
        divider(ui, c);
        let notice = row(ui, 35.);
        changed |= switch(ui, c, notice, "Уведомления поверх окон", &mut cfg.notifications);
        let test = Rect::from_center_size(notice.right_center() - vec2(116., 0.), vec2(120., 34.));
        let kind = if cfg.notifications { Kind::Tinted } else { Kind::Disabled };
        if Action::new("Проверить", "bell")
            .kind(kind)
            .draw(ui, test, c, "test-notice")
            .on_hover_text(tr(ui, "Показать пробное уведомление"))
            .clicked()
            && cfg.notifications
        {
            commands.push(UiCommand::TestNotice);
        }
    });
    ui.add_space(6.);
    heading(ui, "Управление захватом", c);
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 10.;
        changed |= select(
            ui,
            c,
            "Первый блок",
            &mut cfg.primary,
            [("replay", "Мгновенный повтор"), ("record", "Запись видео")],
        );
        divider(ui, c);
        changed |= select(
            ui,
            c,
            "Расположение кнопок",
            &mut cfg.position,
            [("left", "Слева"), ("right", "Справа")],
        );
        divider(ui, c);
        ui.spacing_mut().item_spacing.y = 5.;
        let (replay, moved_replay) = group(ui, c, "Кнопки повтора", REPLAY, &cfg.order);
        ui.add_space(8.);
        let (record, moved_record) = group(ui, c, "Кнопки записи", RECORD, &cfg.order);
        if moved_replay || moved_record {
            cfg.order = replay.into_iter().chain(record).map(str::to_owned).collect();
            changed = true;
        }
    });
    widget_button(ui, c, state.overlay, &cfg.keys, commands);
    changed |= indicator(ui, c, &mut cfg);
    divider(ui, c);
    ui.label(
        RichText::new(tr(ui, concat!("VOID // REPLAY · Версия ", env!("CARGO_PKG_VERSION"))))
            .size(13.)
            .color(c.sub),
    );
    if changed {
        let theme_changed = cfg.theme != state.settings.theme;
        let accent_changed = cfg.accent != state.settings.accent;
        super::overlay::synchronize_palette(&mut cfg, theme_changed, accent_changed);
        commands.push(UiCommand::UpdateSettings(Box::new(cfg)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    #[test]
    fn changing_theme_only_updates_appearance() {
        for width in [560., 690.] {
            let ctx = Context::default();
            theme::windows_fonts(&ctx);
            theme::apply_theme(&ctx, "void", "violet");
            let state = UiState::default();
            let mut commands = Vec::new();
            let pos = pos2(width * 0.30, 72.);
            let press = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            for events in
                [vec![], vec![Event::PointerMoved(pos)], vec![press(true)], vec![press(false)]]
            {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1280.))),
                    events,
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| {
                    render(ui, &state, &mut commands);
                    assert!(ui.min_rect().width() <= width + 1.);
                })
                .drop_without_applying_deltas();
            }
            assert!(
                matches!(commands.as_slice(), [UiCommand::UpdateSettings(update)]
                if update.theme == "glass" && update.keys == state.settings.keys
                && update.order == state.settings.order && update.notifications == state.settings.notifications
                && update.share_overlay == state.settings.share_overlay),
                "{commands:?}"
            );
        }
    }

    #[test]
    fn legacy_order_does_not_duplicate_buttons_or_mix_groups() {
        let ctx = Context::default();
        let c = theme::colors("void", "violet");
        let order = ["mark", "long", "clip", "clip", "record"].map(String::from);
        ctx.run_ui(RawInput::default(), |ui| {
            assert_eq!(group(ui, c, "Повтор", REPLAY, &order), (["clip", "replay"], false));
            assert_eq!(
                group(ui, c, "Запись", RECORD, &order),
                (["mark", "record", "pause"], false)
            );
        })
        .drop_without_applying_deltas();
    }
}
