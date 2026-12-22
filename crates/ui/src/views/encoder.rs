//! The saved preference, local candidates and the running encoder are distinct.
use crate::locale::tr;
use egui::{Align2, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, vec2};
use void_core::{Encoder, Settings};

use crate::{
    UiState,
    design::{hit, label},
    theme::{self, Colors},
};

fn available(state: &UiState, encoder: Encoder) -> bool {
    encoder == Encoder::Auto
        || (encoder == Encoder::Cpu && state.encoders.is_empty())
        || state.encoders.contains(&encoder)
}

const fn provider(encoder: Encoder) -> &'static str {
    match encoder {
        Encoder::Auto => "Подбор",
        Encoder::Nvenc => "NVIDIA",
        Encoder::Amf => "AMD",
        Encoder::Qsv => "Intel",
        Encoder::Cpu => "Процессор",
    }
}

pub(super) fn preset(encoder: Encoder, fast: bool) -> String {
    format!("{} · {}", encoder.label(), encoder.preset(fast))
}

// Never label an Auto session as an available GPU before initialization succeeds.
pub(super) fn summary(state: &UiState) -> String {
    if state.status.active {
        let session = state.live.as_ref().unwrap_or(&state.settings);
        state.status.encoder.map_or_else(
            || "Запуск…".into(),
            |actual| preset(actual, session.potato || session.fast_nvenc),
        )
    } else {
        let cfg = &state.settings;
        if available(state, cfg.encoder) {
            preset(cfg.encoder, cfg.potato || cfg.fast_nvenc)
        } else {
            format!("{} · нет", cfg.encoder.label())
        }
    }
}

fn cpu_warning(c: Colors) -> egui::Color32 {
    if c.fg == theme::INK {
        egui::Color32::from_rgb(143, 69, 20)
    } else {
        egui::Color32::from_rgb(255, 195, 131)
    }
}

fn live_cpu(state: &UiState) -> bool {
    state.status.active && state.status.encoder == Some(Encoder::Cpu)
}

pub(super) fn cpu_fallback(state: &UiState) -> bool {
    live_cpu(state) && state.live.as_ref().is_some_and(|s| s.encoder == Encoder::Auto)
}

pub(super) fn home_badge(ui: &Ui, at: egui::Pos2, c: Colors, state: &UiState) -> bool {
    let caption = summary(state);
    let bounds = Rect::from_center_size(at - vec2(75., 0.), vec2(150., 30.));
    let response = hit(ui, bounds, "encoder-profile", true);
    let color = if live_cpu(state) { cpu_warning(c) } else { c.accent };
    ui.painter().rect(
        bounds,
        10,
        color.gamma_multiply(if response.hovered() { 0.18 } else { 0.09 }),
        Stroke::new(1., color.gamma_multiply(0.23)),
        StrokeKind::Inside,
    );
    label(ui, bounds.center(), Align2::CENTER_CENTER, &caption, 13., true, color);
    response
        .on_hover_text(tr(
            ui,
            if state.status.active {
                "Текущий кодировщик · Открыть настройки видео"
            } else {
                "Выбор кодировщика · Проверка при запуске захвата"
            },
        ))
        .clicked()
}

fn tooltip(encoder: Encoder, enabled: bool, pending: bool) -> String {
    if !enabled {
        if pending {
            return "Пока нет данных о доступных видеокартах.".into();
        }
        return format!(
            "Для {} нужны совместимая видеокарта и поддержка {} в FFmpeg.",
            provider(encoder),
            encoder.label()
        );
    }
    match encoder {
        Encoder::Auto => "Сначала VOID попробует аппаратное кодирование, затем CPU.".into(),
        Encoder::Cpu => {
            "Программное кодирование нагружает процессор и может снизить FPS игры.".into()
        }
        _ => format!(
            "{} · {}. При ошибке запуска VOID сохранит ваш выбор и сообщит о проблеме.",
            provider(encoder),
            encoder.label()
        ),
    }
}

fn tile(
    ui: &Ui,
    bounds: Rect,
    c: Colors,
    encoder: Encoder,
    state: &UiState,
    selected: bool,
) -> bool {
    let enabled = available(state, encoder);
    let response = hit(ui, bounds, ("encoder", encoder.id()), enabled);
    response.widget_info(|| {
        WidgetInfo::selected(Role::RadioButton, enabled, selected, encoder.label())
    });
    let hovered = enabled && response.hovered();
    let (fill, edge) = if selected {
        (c.accent.gamma_multiply(0.13), c.accent)
    } else if hovered {
        (c.accent.gamma_multiply(0.07), c.accent.gamma_multiply(0.55))
    } else {
        (c.fg.gamma_multiply(0.035), c.line)
    };
    let tint = if enabled { 1. } else { 0.58 };
    ui.painter().rect(
        bounds,
        11,
        fill.gamma_multiply(tint),
        Stroke::new(1., edge.gamma_multiply(tint)),
        StrokeKind::Inside,
    );
    let name = encoder.label();
    let fg = if selected { c.accent } else { c.fg };
    label(
        ui,
        bounds.center() - vec2(0., 8.),
        Align2::CENTER_CENTER,
        name,
        14.,
        true,
        fg.gamma_multiply(tint),
    );
    label(
        ui,
        bounds.center() + vec2(0., 10.),
        Align2::CENTER_CENTER,
        provider(encoder),
        12.,
        false,
        c.sub.gamma_multiply(tint),
    );
    if selected {
        ui.painter().circle_filled(bounds.right_top() + vec2(-10., 10.), 3., c.accent);
    }
    let response = response.on_hover_ui(|ui| {
        ui.label(tr(ui, tooltip(encoder, enabled, state.encoders.is_empty())));
    });
    enabled && response.clicked() && !selected
}

fn guidance(ui: &mut Ui, c: Colors, state: &UiState, encoder: Encoder) {
    let warning = !available(state, encoder) || encoder == Encoder::Cpu || live_cpu(state);
    let text = if !available(state, encoder) {
        format!(
            "{} сохранён в профиле, но недоступен на этом ПК. Выберите «Авто» или другой кодировщик.",
            encoder.label()
        )
    } else if cpu_fallback(state) {
        "В режиме «Авто» работает CPU. Нагрузка на процессор может снизить FPS игры.".into()
    } else {
        match encoder {
            Encoder::Auto => "Если аппаратное кодирование не запустится, VOID перейдёт на CPU. Это может снизить FPS игры.".into(),
            Encoder::Cpu => "Кодирование на процессоре может снизить FPS игры. Для снижения нагрузки попробуйте 30 кадр/с.".into(),
            _ => format!("{} · Если {} не запустится, VOID сообщит об ошибке. Для автоматического перехода на CPU выберите «Авто».", provider(encoder), encoder.label()),
        }
    };
    ui.label(RichText::new(tr(ui, text)).size(13.).color(if warning {
        cpu_warning(c)
    } else {
        c.sub
    }));
}

pub(super) fn picker(ui: &mut Ui, c: Colors, state: &UiState, cfg: &mut Settings) -> bool {
    let previous = cfg.encoder;
    let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.), Sense::hover());
    label(ui, header.left_center(), Align2::LEFT_CENTER, "Кодировщик H.264", 15., true, c.fg);
    let status = if state.status.active {
        format!("Сейчас · {}", summary(state))
    } else if available(state, cfg.encoder) {
        format!("{} · Проверка при запуске", preset(cfg.encoder, cfg.potato || cfg.fast_nvenc))
    } else {
        "Недоступен на этом ПК".into()
    };
    label(
        ui,
        header.right_center() - vec2(14., 0.),
        Align2::RIGHT_CENTER,
        &status,
        13.,
        false,
        if live_cpu(state) { cpu_warning(c) } else { c.sub },
    );
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.), Sense::hover());
    let stride = (row.width() + 6.) / 5.;
    for (column, encoder) in (0_u8..).zip(Encoder::ALL) {
        let bounds = Rect::from_min_size(
            row.min + vec2(f32::from(column) * stride, 0.),
            vec2(stride - 6., row.height()),
        );
        if tile(ui, bounds, c, encoder, state, previous == encoder) {
            cfg.encoder = encoder;
        }
    }
    guidance(ui, c, state, cfg.encoder);
    if state.status.active && available(state, cfg.encoder) {
        let next = preset(cfg.encoder, cfg.potato || cfg.fast_nvenc);
        super::quality::hint(
            ui,
            c,
            &format!("Следующий сеанс · {next}. Текущий захват продолжится без изменений."),
        );
    }
    previous != cfg.encoder
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tab, UiCommand, VoidUi};
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    #[test]
    fn only_a_confirmed_encoder_is_reported_as_running() {
        let mut state = UiState::default();
        assert!(available(&state, Encoder::Auto) && available(&state, Encoder::Cpu));
        assert!(!available(&state, Encoder::Nvenc));
        state.encoders = vec![Encoder::Auto];
        assert!(!available(&state, Encoder::Cpu));
        state.settings.encoder = Encoder::Amf;
        assert!(summary(&state).contains("нет"));
        state.encoders = Encoder::ALL.to_vec();
        assert_eq!(summary(&state), preset(Encoder::Amf, false));
        state.settings.potato = true;
        assert_eq!(summary(&state), preset(Encoder::Amf, true));
        state.status.active = true;
        state.live = Some(Settings::default());
        assert_eq!(summary(&state), "Запуск…");
        state.status.encoder = Some(Encoder::Cpu);
        assert_eq!(summary(&state), preset(Encoder::Cpu, false));
        assert!(cpu_fallback(&state));
        assert_eq!(state.settings.encoder, Encoder::Amf);
    }

    fn open_advanced(labels: &[(String, Pos2)], mut frame: impl FnMut(Vec<Event>)) {
        let pos = labels
            .iter()
            .find(|(text, _)| text.starts_with("Дополнительно"))
            .expect("advanced controls must be reachable")
            .1;
        for pressed in [true, false] {
            frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        for _ in 0..20 {
            frame(vec![]);
        }
    }

    fn exercise_picker(name: &str, overlay: bool) {
        let ctx = Context::default();
        theme::windows_fonts(&ctx);
        let mut app = VoidUi::new();
        if overlay {
            app.open_overlay_page(Tab::Quality);
        } else {
            app.tab = Tab::Quality;
        }
        let mut state = UiState {
            settings: Settings {
                theme: name.into(),
                encoder: Encoder::Amf,
                potato: true,
                ..Default::default()
            },
            live: Some(Settings::default()),
            encoders: vec![Encoder::Auto, Encoder::Nvenc, Encoder::Cpu],
            overlay,
            ..Default::default()
        };
        state.status.active = true;
        state.status.encoder = Some(Encoder::Nvenc);
        if overlay {
            state.settings.encoder = Encoder::Cpu;
            state.encoders = Encoder::ALL.to_vec();
        }
        let size = if overlay { vec2(1920., 1080.) } else { vec2(800., 520.) };
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let mut frame = |events| {
            let input = RawInput { screen_rect: Some(screen), events, ..RawInput::default() };
            let mut commands = Vec::new();
            let output = ctx.run_ui(input, |ui| {
                commands.extend(app.render(ui, &state));
            });
            let mut labels = Vec::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    let bounds = Rect::from_min_size(text.pos, text.galley.size());
                    if shape.clip_rect.intersect(screen).contains_rect(bounds)
                        && !text.galley.elided
                    {
                        labels.push((text.galley.text().to_owned(), bounds.center()));
                    }
                }
            }
            output.drop_without_applying_deltas();
            (commands, labels)
        };
        for _ in 0..4 {
            assert!(frame(vec![]).0.is_empty());
        }
        let (_, labels) = frame(vec![]);
        open_advanced(&labels, |input| {
            let _ = frame(input);
        });
        let (_, labels) = frame(vec![]);
        let locate = |target: &str| {
            labels.iter().find_map(|(text, pos)| (text == target).then_some(*pos)).unwrap_or_else(
                || panic!("missing {target}, {name}, overlay={overlay}: {labels:?}"),
            )
        };
        for item in Encoder::ALL {
            let _ = locate(item.label());
        }
        let _ = locate(&format!("Сейчас · {}", preset(Encoder::Nvenc, false)));
        let mut click = |encoder: Encoder| {
            let pos = locate(encoder.label());
            let press = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            assert!(frame(vec![Event::PointerMoved(pos)]).0.is_empty());
            assert!(frame(vec![press(true)]).0.is_empty());
            frame(vec![press(false)]).0
        };
        // Unsupported saved AMF stays selected until an explicit, supported choice.
        for selected in Encoder::ALL {
            let commands = click(selected);
            if selected == state.settings.encoder || !state.encoders.contains(&selected) {
                assert!(commands.is_empty());
                continue;
            }
            assert!(
                matches!(commands.as_slice(), [UiCommand::UpdateSettings(cfg)]
                if cfg.encoder == selected && cfg.potato && cfg.mbps == state.settings.mbps
                   && cfg.keys == state.settings.keys && cfg.bitrates == state.settings.bitrates),
                "{name} {overlay} {selected:?}: {commands:?}"
            );
        }
    }

    #[test]
    fn encoder_tiles_fit_and_click_in_every_panel_and_overlay_theme() {
        for &(name, _) in theme::THEMES {
            for overlay in [false, true] {
                exercise_picker(name, overlay);
            }
        }
    }
}
