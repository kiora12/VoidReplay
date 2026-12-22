//! The same update controls run in the settings panel and on the overlay.
use super::quality::{hint, row};
use crate::locale::tr;
use crate::{
    UiCommand, UiState,
    design::{Action, Kind, card, clipped, logo, toggle},
    format_bytes,
    theme::Colors,
};
use egui::{Rect, RichText, Sense, Stroke, Ui, vec2};
use void_core::updates::{Action as Request, Phase, View};

fn header(ui: &mut Ui, c: Colors, view: &View) {
    let r = ui.allocate_exact_size(vec2(ui.available_width(), 56.), Sense::hover()).0;
    let tile = Rect::from_center_size(r.left_center() + vec2(27., 0.), vec2(54., 54.));
    ui.painter().rect_filled(tile, 15, c.accent.gamma_multiply(0.11));
    logo(ui, tile.shrink2(vec2(10., 13.)), c);
    let width = (r.width() - 68.).max(1.);
    let line = Rect::from_min_size(r.left_top() + vec2(68., 3.), vec2(width, 26.));
    clipped(ui, line, concat!("VOID  ", env!("CARGO_PKG_VERSION")), 21., true, c.fg);
    let package = if view.installer {
        "Установлена через MSI"
    } else {
        "Портативная версия"
    };
    clipped(
        ui,
        line.translate(vec2(0., 23.)),
        &format!("{package}  ·  Windows x64"),
        13.,
        false,
        c.sub,
    );
    ui.add_space(3.);
    let line = ui.allocate_exact_size(vec2(ui.available_width(), 1.), Sense::hover()).0;
    ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1., c.line));
}

fn progress(ui: &mut Ui, c: Colors, done: u64, total: u64) {
    let current = done.min(total);
    let percent = current.saturating_mul(100).checked_div(total).unwrap_or(0).min(100);
    let fraction = f32::from(u16::try_from(percent).unwrap_or(0)) / 100.;
    let rect = ui.allocate_exact_size(vec2(ui.available_width(), 7.), Sense::hover()).0;
    ui.painter().rect_filled(rect, 4, c.field);
    if fraction > 0. {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(rect.width() * fraction, 7.)),
            4,
            c.accent,
        );
    }
    hint(ui, c, &format!("{} из {}  ·  {percent}%", format_bytes(current), format_bytes(total)));
}

fn status(ui: &mut Ui, c: Colors, state: &UiState) {
    let v = &state.update;
    let source = if v.local { "из файла" } else { "на GitHub" };
    match &v.phase {
        Phase::Idle => hint(ui, c, "Проверьте, есть ли новая стабильная версия VOID на GitHub."),
        Phase::Checking => hint(ui, c, &format!("Проверяем описание выпуска {source}…")),
        Phase::Current => {
            ui.colored_label(
                c.accent,
                tr(
                    ui,
                    if v.local {
                        "В файле нет более новой версии"
                    } else {
                        "Новых версий нет"
                    },
                ),
            );
            hint(ui, c, &format!("Версия {source}  ·  {}", v.version));
        }
        Phase::Failed(reason) => {
            ui.colored_label(c.fg, tr(ui, "Обновление не выполнено"));
            hint(ui, c, reason);
        }
        Phase::Available | Phase::Ready => {
            let ready = v.phase == Phase::Ready;
            let verb = if ready {
                "Готова к установке"
            } else {
                "Доступна версия"
            };
            ui.label(
                RichText::new(tr(ui, format!("{verb} {}  ·  {}", v.version, format_bytes(v.size))))
                    .size(17.)
                    .strong()
                    .color(c.accent),
            );
            ui.label(RichText::new(&v.notes).size(14.).color(c.fg));
            if ready {
                hint(ui, c, "Подпись и SHA-256 проверены. После обновления VOID откроется в трее.");
                if state.status.recording || state.status.paused || state.exporting {
                    ui.colored_label(
                        c.accent,
                        tr(ui, "Для установки завершите запись и сохранение файлов."),
                    );
                } else if state.status.replay {
                    ui.colored_label(c.accent, tr(ui,"Сохраните нужный момент сейчас. Буфер очистится, затем повтор возобновится на том же источнике."));
                }
            }
        }
        Phase::Downloading(bytes) => {
            let verb = if v.local { "Копируем" } else { "Загружаем" };
            ui.colored_label(c.fg, tr(ui, format!("{verb} VOID {}…", v.version)));
            progress(ui, c, *bytes, v.size);
        }
        Phase::Verifying => hint(ui, c, "Проверяем контрольную сумму пакета…"),
        Phase::Preparing => hint(ui, c, "Готовим обновление. Дождитесь перезапуска VOID в трее."),
        Phase::Cancelling => hint(ui, c, "Отменяем загрузку…"),
    }
}

fn controls(ui: &mut Ui, c: Colors, state: &UiState, commands: &mut Vec<UiCommand>) {
    let view = &state.update;
    let busy = state.status.recording || state.status.paused || state.exporting;
    let primary = match view.phase {
        Phase::Idle | Phase::Current | Phase::Failed(_) => {
            Some(("Проверить обновления", "refresh", Request::Check))
        }
        Phase::Available => Some((
            if view.local {
                "Подготовить пакет"
            } else {
                "Скачать обновление"
            },
            "download",
            Request::Download,
        )),
        Phase::Ready => Some(("Установить и перезапустить", "check", Request::Install)),
        Phase::Checking | Phase::Downloading(_) | Phase::Verifying => None,
        Phase::Preparing | Phase::Cancelling => return,
    };
    let local = matches!(view.phase, Phase::Idle | Phase::Current | Phase::Failed(_));
    let offer = matches!(view.phase, Phase::Available);
    let title = if local {
        "Из файла"
    } else if offer {
        "Позже"
    } else {
        "Отменить"
    };
    let width = ui.available_width();
    let stacked = width < 399. && primary.is_some();
    let height = if stacked { 87. } else { 40. };
    let area = ui.allocate_exact_size(vec2(width, height), Sense::hover()).0;
    let secondary = if stacked {
        Rect::from_min_size(area.min + vec2(0., 47.), vec2(width, 40.))
    } else {
        Rect::from_min_size(
            area.right_top() - vec2(width.min(126.), 0.),
            vec2(width.min(126.), 40.),
        )
    };
    if let Some((name, glyph, request)) = primary {
        let w = if stacked { width } else { width - secondary.width() - 10. };
        let rect = Rect::from_min_size(area.min, vec2(w, 40.));
        let enabled = !(busy && view.phase == Phase::Ready);
        let kind = if enabled { Kind::Primary } else { Kind::Disabled };
        if Action::new(name, glyph).kind(kind).draw(ui, rect, c, ("update-start", name)).clicked()
            && enabled
        {
            commands.push(UiCommand::Update(request));
        }
    }
    let response = Action::new(title, if local { "folder" } else { "" }).draw(
        ui,
        secondary,
        c,
        "update-secondary",
    );
    if local {
        if response
            .on_hover_text(tr(ui, "Выбрать VoidReplay-update.json рядом с ZIP или MSI"))
            .clicked()
        {
            commands.push(UiCommand::PickUpdate);
        }
    } else if response.clicked() {
        commands.push(UiCommand::Update(Request::Cancel));
    }
}

pub(crate) fn render(ui: &mut Ui, state: &UiState, c: Colors, commands: &mut Vec<UiCommand>) {
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 11.;
        header(ui, c, &state.update);
        status(ui, c, state);
        ui.add_space(1.);
        controls(ui, c, state, commands);
        if !state.update.last_checked.is_empty() {
            hint(ui, c, &format!("Последняя проверка на GitHub  ·  {}", state.update.last_checked));
        }
    });
    card(ui, c, |ui| {
        row(
            ui,
            44.,
            |ui| {
                ui.label(
                    RichText::new(tr(ui, "Проверять раз в сутки")).size(15.).strong().color(c.fg),
                );
                hint(
                    ui,
                    c,
                    "VOID отметит новую версию в меню. Скачивание и установку вы запускаете сами.",
                );
            },
            |ui| {
                let mut enabled = state.settings.check_updates;
                if toggle(ui, &mut enabled, c.accent) {
                    let mut config = state.settings.clone();
                    config.check_updates = enabled;
                    commands.push(UiCommand::UpdateSettings(Box::new(config)));
                }
            },
        );
        ui.add_space(5.);
        hint(ui, c, "Источник обновлений  ·  github.com/kiora12/VoidReplay");
        hint(ui, c, "Клипы, игровые профили и настройки остаются на компьютере.");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::colors;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    fn click(state: &UiState, x: f32) -> Vec<UiCommand> {
        let ctx = Context::default();
        let mut out = Vec::new();
        let pos = Pos2::new(x, 19.);
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for events in
            [vec![], vec![Event::PointerMoved(pos)], vec![press(true)], vec![press(false)]]
        {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 100.))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| controls(ui, colors("void", "violet"), state, &mut out))
                .drop_without_applying_deltas();
        }
        out
    }

    #[test]
    fn separate_actions_and_no_install_while_recording() {
        let mut state = UiState::default();
        assert!(!state.settings.check_updates);
        assert!(matches!(click(&state, 80.).as_slice(), [UiCommand::Update(Request::Check)]));
        assert!(matches!(click(&state, 570.).as_slice(), [UiCommand::PickUpdate]));
        state.update.phase = Phase::Available;
        assert!(matches!(click(&state, 80.).as_slice(), [UiCommand::Update(Request::Download)]));
        state.update.phase = Phase::Downloading(1);
        assert!(matches!(click(&state, 570.).as_slice(), [UiCommand::Update(Request::Cancel)]));
        state.update.phase = Phase::Ready;
        state.status.recording = true;
        assert!(click(&state, 80.).is_empty());
        state.status.recording = false;
        state.status.replay = true;
        assert!(matches!(click(&state, 80.).as_slice(), [UiCommand::Update(Request::Install)]));
    }

    #[test]
    fn overlay_page_cards_and_selected_tab_have_no_decorative_outline() {
        let ctx = Context::default();
        let mut app = crate::VoidUi::new();
        let mut state = UiState { overlay: true, ..UiState::default() };
        state.settings.theme = "glass".into();
        app.open_overlay_page(crate::Tab::Updates);
        for frame in 0..3 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(992., 500.))),
                time: Some(f64::from(frame)),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                let _ = app.render(ui, &state);
            });
            if frame == 2 {
                let mut cards = 0;
                for item in &output.shapes {
                    if let egui::Shape::Rect(r) = &item.shape {
                        if r.rect.width() > 500. && r.rect.height() > 90. {
                            cards += 1;
                        }
                        assert!(r.stroke.is_empty(), "unexpected outline on {:?}", r.rect);
                    }
                }
                assert!(cards >= 2);
            }
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn all_states_fit_settings_and_narrow_overlay() {
        for width in [345., 520., 850.] {
            let ctx = Context::default();
            for phase in [
                Phase::Idle,
                Phase::Checking,
                Phase::Available,
                Phase::Downloading(19),
                Phase::Verifying,
                Phase::Ready,
                Phase::Preparing,
                Phase::Current,
                Phase::Failed("Проверьте доступ к GitHub.".into()),
            ] {
                let state = UiState {
                    overlay: width < 400.,
                    update: View {
                        phase,
                        version: "0.20.1".into(),
                        notes: "Изменения в выпуске VOID.".into(),
                        size: 115,
                        ..View::default()
                    },
                    ..UiState::default()
                };
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1600.))),
                    ..Default::default()
                };
                let mut commands = vec![];
                ctx.run_ui(input, |ui| {
                    render(ui, &state, colors("glass", "violet"), &mut commands);
                    assert!(
                        ui.min_rect().width() <= width + 1.,
                        "width {width}, {:?}",
                        state.update.phase
                    );
                })
                .drop_without_applying_deltas();
                assert!(commands.is_empty());
            }
        }
    }
}
