//! Capture dashboard and shared capture controls for the overlay.
use crate::{
    Tab, UiCommand, UiState, VoidUi,
    design::{self, Action, Kind, label},
    format_duration_hhmmss, format_duration_mmss,
    icons::icon,
    theme::{Colors, RED, colors},
};
use egui::{Align2, Color32 as C, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use void_core::CaptureCommand as Cmd;

pub(crate) fn source(
    ui: &Ui,
    bounds: Rect,
    c: Colors,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
    compact: bool,
) {
    let button_x = bounds.right() - bounds.height() / 2.;
    let right = Rect::from_center_size(
        pos2(button_x, bounds.center().y),
        vec2(bounds.height(), bounds.height()),
    );
    if Action::new("", "refresh")
        .draw(ui, right, c, "refresh")
        .on_hover_text("Обновить список окон и устройств")
        .clicked()
    {
        out.push(UiCommand::Refresh);
    }
    let area = Rect::from_min_max(bounds.min, pos2(right.left() - 10., bounds.bottom()));
    let resp = design::hit(ui, area, "pick-source", true);
    let fg = if resp.hovered() { c.accent } else { c.fg };
    let selected = state.sources.iter().find(|config| config.id == state.settings.source);
    let name = selected.map_or(
        if state.settings.source.is_empty() {
            "Выберите окно игры"
        } else {
            "Источник недоступен"
        },
        |config| config.name.as_str(),
    );
    let glyph = area.left_center() + vec2(17., 0.);
    if compact {
        ui.painter().rect(
            area,
            10,
            C::from_black_alpha(28),
            Stroke::new(1., c.line),
            egui::StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(
            Rect::from_center_size(glyph, vec2(36., 36.)),
            10,
            c.accent.gamma_multiply(0.12),
        );
    }
    icon(
        ui.painter(),
        glyph,
        if selected.is_some_and(|config| config.monitor) { "screen" } else { "window" },
        18.,
        c.accent,
    );
    icon(ui.painter(), area.right_center() - vec2(14., 0.), "down", 18., c.sub);
    let mut name_box = area.shrink2(vec2(if compact { 35. } else { 48. }, 0.));
    if !compact {
        label(
            ui,
            name_box.left_center() - vec2(0., 11.),
            Align2::LEFT_CENTER,
            "Источник захвата",
            12.,
            false,
            c.sub,
        );
        name_box = name_box.translate(vec2(0., 8.));
    }
    design::clipped(ui, name_box, name, if compact { 13. } else { 16. }, true, fg);
    egui::Popup::menu(&resp).width(area.width().max(320.)).show(|ui| {
        ui.set_max_width(area.width().max(320.));
        egui::ScrollArea::vertical().max_height(300.).show(ui, |ui| {
            if state.sources.is_empty() {
                ui.weak("Нет доступных окон. Обновите список.");
            }
            for monitor in [false, true] {
                if state.sources.iter().any(|config| config.monitor == monitor) {
                    ui.small(if monitor { "Мониторы" } else { "Окна" });
                }
                for src in state.sources.iter().filter(|config| config.monitor == monitor) {
                    if ui
                        .add(
                            egui::Button::selectable(src.id == state.settings.source, &src.name)
                                .truncate(),
                        )
                        .on_hover_text(&src.name)
                        .clicked()
                    {
                        if monitor {
                            app.monitor_dialog = Some(src.clone());
                        } else {
                            let mut config = state.settings.clone();
                            config.source.clone_from(&src.id);
                            if config.chat == src.pid {
                                config.chat = 0;
                            }
                            out.push(UiCommand::UpdateSettings(Box::new(config)));
                        }
                        ui.close();
                    }
                }
            }
        });
    });
}

fn ribbon(ui: &Ui, bounds: Rect, accent: C) {
    let rect = Rect::from_min_max(
        bounds.right_top() - vec2(bounds.width() * 0.69, 0.),
        bounds.right_bottom() - vec2(0., bounds.height() * 0.31),
    );
    let map = |x, y| rect.min + vec2(rect.width() * x / 460., rect.height() * y / 180.);
    let painter = ui.painter().with_clip_rect(bounds.shrink(1.).intersect(ui.clip_rect()));
    let bezier = |points: [egui::Pos2; 4], t: f32| {
        let [start, first, second, join] = points;
        let step = 1. - t;
        start
            + (first - start) * (3. * step * step * t)
            + (second - start) * (3. * step * t * t)
            + (join - start) * t.powi(3)
    };
    for i in 0_u8..50 {
        let t = f32::from(i) / 49.;
        let start = map(-10., t.mul_add(95., 84.));
        let first = map(120., t.mul_add(126., 43.));
        let cc = map(160., t.mul_add(-152., 169.));
        let join = map(292., t.mul_add(-35., 112.));
        let last = map(388., t.mul_add(199., -49.));
        let end = map(478., t.mul_add(112., 30.));
        // Fade the lines into the card underneath the timer. The two Beziers
        // share a tangent, so there is no visible joint halfway through the wave.
        let mut mesh = egui::Mesh::default();
        let alpha = 0.55_f32.mul_add((1. - t).powi(2), 0.15);
        for step in 0_u16..=112 {
            let point = if step <= 58 {
                bezier([start, first, cc, join], f32::from(step) / 58.)
            } else {
                bezier([join, join + (join - cc), last, end], f32::from(step - 58) / 54.)
            };
            let relative = ((point.x - rect.left()) / rect.width()).clamp(0., 1.);
            let col = accent.gamma_multiply(alpha * (relative * 1.28).min(1.).powi(2));
            for (dy, color) in [(-1., C::TRANSPARENT), (0., col), (1., C::TRANSPARENT)] {
                mesh.colored_vertex(point + vec2(0., dy), color);
            }
            if step > 0 {
                let vertex = u32::from(step) * 3;
                for n in [vertex, vertex + 1] {
                    mesh.add_triangle(n - 3, n, n + 1);
                    mesh.add_triangle(n - 3, n + 1, n - 2);
                }
            }
        }
        painter.add(Shape::mesh(mesh));
    }
}

pub(crate) fn clip_action(ui: &Ui, r: Rect, c: Colors, state: &UiState, out: &mut Vec<UiCommand>) {
    let ready =
        state.status.replay && state.status.seconds > 0. && state.status.clip_cooldown_ms == 0;
    let wait = state.status.clip_cooldown_ms.div_ceil(1000);
    let title = if wait > 0 {
        format!("Ещё {wait} с")
    } else {
        "Сохранить клип".to_owned()
    };
    let resp = Action::new(&title, "")
        .kind(if ready { Kind::Primary } else { Kind::Disabled })
        .key(&state.settings.keys[0])
        .draw(ui, r, c, "save-clip");
    if ready && resp.clicked() {
        out.push(UiCommand::Capture(Cmd::Clip));
    }
    if !ready {
        resp.on_hover_text(if state.status.replay {
            "Дождитесь новых кадров"
        } else {
            "Включите мгновенный повтор"
        });
    }
}

pub(crate) fn record_actions(
    ui: &Ui,
    bounds: Rect,
    c: Colors,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let settings = &state.settings;
    let st = &state.status;
    if !st.recording && state.live.as_ref().unwrap_or(settings).potato {
        Action::new("Только клипы", "replay")
            .kind(Kind::Disabled)
            .draw(ui, bounds, c, "potato-only")
            .on_hover_text("Для записи видео выключите Potato Mode в разделе «Видео и повтор».");
        return;
    }
    let mut button = bounds;
    if st.recording {
        let side_width = bounds.height().min(42.);
        let mut x = bounds.left();
        let mut group = ["record", "pause", "mark"];
        group.sort_by_key(|key| settings.order.iter().position(|k| k == key).unwrap_or(usize::MAX));
        for id in group {
            let width = if id == "record" {
                (-2_f32).mul_add(side_width + 8., bounds.width())
            } else {
                side_width
            };
            let side = Rect::from_min_size(pos2(x, bounds.top()), vec2(width, bounds.height()));
            x += width + 8.;
            let (glyph, action, key, desc) = match id {
                "record" => {
                    button = side;
                    continue;
                }
                "pause" => (
                    if st.paused { "play" } else { "pause" },
                    Cmd::Pause,
                    &settings.keys[2],
                    if st.paused { "Продолжить" } else { "Пауза" },
                ),
                _ => ("flag", Cmd::Mark, &settings.keys[3], "Добавить метку"),
            };
            let allowed = !(action == Cmd::Mark && st.paused);
            if Action::new("", glyph)
                .kind(if allowed { Kind::Normal } else { Kind::Disabled })
                .draw(ui, side, c, glyph)
                .on_hover_text(format!("{desc} · {key}"))
                .clicked()
                && allowed
            {
                out.push(UiCommand::Capture(action));
            }
        }
    }
    let act = if st.recording {
        Action::new("Завершить", "stop").kind(Kind::Danger)
    } else {
        Action::new("Начать запись", "record")
    };
    if act.key(&settings.keys[1]).draw(ui, button, c, "record").clicked() {
        out.push(UiCommand::Capture(Cmd::Record));
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "record and replay cards follow one shared adaptive layout and user-defined order"
)]
pub fn render(
    app: &mut VoidUi,
    ui: &mut Ui,
    state: &UiState,
    _accent: C,
    out: &mut Vec<UiCommand>,
) {
    let settings = &state.settings;
    let active = state.live.as_ref().unwrap_or(settings).effective_capture();
    let cfg = &active;
    let st = &state.status;
    let c = colors(&settings.theme, &settings.accent);
    let small = ui.ctx().content_rect().height() < 620. || ui.available_width() < 610.;
    let pad = if small { 18. } else { 24. };
    let (bounds, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), if small { 61. } else { 72. }),
        Sense::hover(),
    );
    design::shell(ui, bounds, c);
    let picker =
        Rect::from_center_size(bounds.center(), vec2((-2_f32).mul_add(pad, bounds.width()), 38.));
    source(ui, picker, c, app, state, out, false);
    ui.add_space(3.);
    for recording in [settings.primary == "record", settings.primary != "record"] {
        let height = match (recording, small) {
            (true, true) => 78.,
            (true, false) => 104.,
            (false, true) => 211.,
            _ => 272.,
        };
        let (bounds, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        design::shell(ui, bounds, c);
        let left = bounds.left() + pad;
        let right = bounds.right() - pad;
        let top = bounds.top() + if small { 27. } else { 38. };
        let font_size = if small { 16. } else { 18. };
        if recording {
            let side = settings.position == "left";
            let width = if st.recording { 295. } else { 192. };
            let start = if side { right - 159. } else { left };
            icon(
                ui.painter(),
                pos2(start + 11., top),
                "record",
                22.,
                if st.recording { RED } else { c.accent },
            );
            label(
                ui,
                pos2(start + 32., top),
                Align2::LEFT_CENTER,
                "Запись видео",
                font_size,
                true,
                c.fg,
            );
            label(
                ui,
                pos2(start + 32., top + if small { 23. } else { 28. }),
                Align2::LEFT_CENTER,
                &format_duration_hhmmss(st.elapsed),
                font_size,
                true,
                if st.recording { RED } else { c.sub },
            );
            let actions = Rect::from_center_size(
                pos2(if side { left + width / 2. } else { right - width / 2. }, bounds.center().y),
                vec2(width, if small { 40. } else { 44. }),
            );
            record_actions(ui, actions, c, state, out);
        } else {
            if settings.theme != "minimal" && !settings.potato {
                design::glass(ui, bounds, c.accent.gamma_multiply(0.08), C::TRANSPARENT, c.radius);
                ribbon(ui, bounds, c.accent);
            }
            icon(ui.painter(), pos2(left + 11., top), "replay", 22., c.accent);
            label(
                ui,
                pos2(left + 32., top),
                Align2::LEFT_CENTER,
                if st.waiting {
                    "Повтор · ожидание"
                } else {
                    "Мгновенный повтор"
                },
                font_size,
                true,
                c.fg,
            );
            if super::encoder::home_badge(ui, pos2(right, top), c, state) {
                app.tab = Tab::Quality;
            }
            let pos = pos2(left, bounds.top() + if small { 74. } else { 98. });
            let timer = label(
                ui,
                pos,
                Align2::LEFT_CENTER,
                &format_duration_mmss(st.seconds),
                if small { 38. } else { 46. },
                true,
                c.fg,
            );
            let duration = format_duration_mmss(design::replay_seconds(cfg.before));
            label(
                ui,
                pos2(timer.right() + 12., pos.y + 11.),
                Align2::LEFT_CENTER,
                &format!("из {duration} в буфере"),
                14.,
                false,
                c.sub,
            );
            let progress = Rect::from_min_size(
                pos2(left, bounds.top() + if small { 106. } else { 139. }),
                vec2(right - left, 7.),
            );
            design::meter(
                ui,
                progress,
                design::fraction(st.seconds / design::replay_seconds(cfg.before)),
                80,
                c.accent,
                c.fg.gamma_multiply(0.14),
            );
            let bh = if small { 40. } else { 44. };
            let top_y = bounds.bottom() - if small { 83. } else { 102. };
            let left_x = if settings.position == "left" { left } else { right - 394. };
            let primary_button = Rect::from_min_size(pos2(left_x, top_y), vec2(184., bh));
            let secondary_button = Rect::from_min_size(pos2(left_x + 194., top_y), vec2(200., bh));
            let (primary_button, secondary_button) =
                if settings.order.iter().position(|k| k == "clip").unwrap_or(usize::MAX)
                    < settings.order.iter().position(|k| k == "replay").unwrap_or(usize::MAX)
                {
                    (secondary_button, primary_button)
                } else {
                    (primary_button, secondary_button)
                };
            let on = st.replay;
            if Action::new(
                if on {
                    "Выключить повтор"
                } else {
                    "Включить повтор"
                },
                "power",
            )
            .kind(if on { Kind::Normal } else { Kind::Primary })
            .draw(ui, primary_button, c, "replay")
            .clicked()
            {
                out.push(UiCommand::Capture(Cmd::Replay));
            }
            clip_action(ui, secondary_button, c, state, out);
            let line = if st.waiting {
                "Повтор ждёт активности и продолжится автоматически.".to_owned()
            } else if on && super::encoder::cpu_fallback(state) {
                format!("Запись на CPU может снизить FPS игры. Клип · {}", settings.keys[0])
            } else if on {
                format!(
                    "Повтор включён. Клавиша {} сохранит последние {} с игры.",
                    settings.keys[0], cfg.before
                )
            } else {
                "Повтор кодирует видео в фоне. При 30 кадр/с нагрузка ниже.".to_owned()
            };
            design::clipped(
                ui,
                Rect::from_center_size(
                    pos2(bounds.center().x, bounds.bottom() - if small { 24. } else { 36. }),
                    vec2(right - left, 22.),
                ),
                &line,
                13.,
                false,
                c.sub,
            );
        }
        ui.add_space(3.);
    }
    let width = ui.available_width();
    let (bounds, _) = ui.allocate_exact_size(vec2(width, 34.), Sense::hover());
    let mut box1 = bounds;
    box1.max.x = bounds.left() + if small { 195. } else { 220. };
    let mut box2 = box1;
    box2.min.x = box1.right() + 6.;
    box2.max.x = box2.min.x + 160.;
    let mut box3 = bounds;
    box3.min.x = box2.right() + 6.;
    if Action::new(&format!("{}p · {} кадр/с · {} Мбит/с", cfg.height, cfg.fps, cfg.mbps), "tune")
        .kind(Kind::Ghost)
        .draw(ui, box1, c, "profile")
        .clicked()
    {
        app.tab = Tab::Quality;
    }
    let eco = settings.fps == 60;
    if Action::new(
        if settings.potato {
            "Вернуть профиль"
        } else if eco {
            "Экономный · 1080p30"
        } else {
            "Обычный · 1080p60"
        },
        "",
    )
    .kind(Kind::Tinted)
    .draw(ui, box2, c, "fps")
    .clicked()
    {
        let mut next = settings.clone();
        if next.potato {
            next.potato = false;
        } else {
            next.fps = if eco { 30 } else { 60 };
            next.height = 1080;
            next.width = 1920;
            if next.fast_nvenc && next.mbps == 25 {
                next.mbps = 20;
            }
            next.fast_nvenc = false;
        }
        out.push(UiCommand::UpdateSettings(Box::new(next)));
    }
    let mut audio = match cfg.audio.as_str() {
        "game" => "Звук игры",
        "system" => "Звук Windows",
        _ => "Без звука",
    }
    .to_owned();
    if cfg.audio != "off" && !cfg.mic.is_empty() {
        audio.push_str(" + микрофон");
    }
    if cfg.audio == "game" && cfg.chat != 0 {
        audio.push_str(" + чат");
    }
    if Action::new(&audio, "wave")
        .kind(Kind::Ghost)
        .draw(ui, box3, c, "mixer")
        .on_hover_text(&audio)
        .clicked()
    {
        app.tab = Tab::Audio;
        out.push(UiCommand::Refresh);
    }
    if st.drops > 0 {
        let busy = st.drops.saturating_sub(st.resize_drops);
        let color = if busy > 0 { RED } else { c.sub };
        ui.colored_label(color, format!("Пропуски за сеанс {} · смена размера {} · кодировщик {}", st.drops, st.resize_drops, busy))
            .on_hover_text("Смена размера окна или экрана учитывается отдельно. «Кодировщик» означает, что все поверхности кодировщика были заняты. Счётчики накопительные за текущий сеанс.");
    }
    if state.free_bytes.is_some_and(|b| b < 2_147_483_648) {
        ui.colored_label(RED, "На диске осталось менее 2 ГБ.");
    }
}
