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
    r: Rect,
    c: Colors,
    app: &mut VoidUi,
    state: &UiState,
    out: &mut Vec<UiCommand>,
    compact: bool,
) {
    let x = r.right() - r.height() / 2.;
    let right = Rect::from_center_size(pos2(x, r.center().y), vec2(r.height(), r.height()));
    if Action::new("", "refresh")
        .draw(ui, right, c, "refresh")
        .on_hover_text("Обновить список окон и устройств")
        .clicked()
    {
        out.push(UiCommand::Refresh);
    }
    let area = Rect::from_min_max(r.min, pos2(right.left() - 10., r.bottom()));
    let resp = design::hit(ui, area, "pick-source", true);
    let fg = if resp.hovered() { c.accent } else { c.fg };
    let selected = state.sources.iter().find(|s| s.id == state.settings.source);
    let name = selected.map_or(
        if state.settings.source.is_empty() {
            "Выберите окно игры"
        } else {
            "Источник недоступен"
        },
        |s| s.name.as_str(),
    );
    let g = area.left_center() + vec2(17., 0.);
    if !compact {
        ui.painter().rect_filled(
            Rect::from_center_size(g, vec2(36., 36.)),
            10,
            c.accent.gamma_multiply(0.12),
        );
    } else {
        ui.painter().rect(
            area,
            10,
            C::from_black_alpha(28),
            Stroke::new(1., c.line),
            egui::StrokeKind::Inside,
        );
    }
    icon(
        ui.painter(),
        g,
        if selected.is_some_and(|s| s.monitor) { "screen" } else { "window" },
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
                if state.sources.iter().any(|s| s.monitor == monitor) {
                    ui.small(if monitor { "Мониторы" } else { "Окна" });
                }
                for src in state.sources.iter().filter(|s| s.monitor == monitor) {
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
                            let mut s = state.settings.clone();
                            s.source.clone_from(&src.id);
                            if s.chat == src.pid {
                                s.chat = 0;
                            }
                            out.push(UiCommand::UpdateSettings(Box::new(s)));
                        }
                        ui.close();
                    }
                }
            }
        });
    });
}

fn ribbon(ui: &Ui, r: Rect, accent: C) {
    let rect = Rect::from_min_max(
        r.right_top() - vec2(r.width() * 0.69, 0.),
        r.right_bottom() - vec2(0., r.height() * 0.31),
    );
    let map = |x, y| rect.min + vec2(rect.width() * x / 460., rect.height() * y / 180.);
    let painter = ui.painter().with_clip_rect(r.shrink(1.).intersect(ui.clip_rect()));
    let bezier = |points: [egui::Pos2; 4], t: f32| {
        let [a, b, c, d] = points;
        let k = 1. - t;
        a + (b - a) * (3. * k * k * t) + (c - a) * (3. * k * t * t) + (d - a) * t.powi(3)
    };
    for i in 0..50 {
        let t = i as f32 / 49.;
        let a = map(-10., 84. + t * 95.);
        let b = map(120., 43. + t * 126.);
        let cc = map(160., 169. - t * 152.);
        let d = map(292., 112. - t * 35.);
        let e = map(388., -49. + t * 199.);
        let f = map(478., 30. + t * 112.);
        // Fade the lines into the card underneath the timer. The two Beziers
        // share a tangent, so there is no visible joint halfway through the wave.
        let mut mesh = egui::Mesh::default();
        let alpha = 0.15 + 0.55 * (1. - t).powi(2);
        for k in 0..=112 {
            let p = if k <= 58 {
                bezier([a, b, cc, d], k as f32 / 58.)
            } else {
                bezier([d, d + (d - cc), e, f], (k - 58) as f32 / 54.)
            };
            let u = ((p.x - rect.left()) / rect.width()).clamp(0., 1.);
            let col = accent.gamma_multiply(alpha * (u * 1.28).min(1.).powi(2));
            for (dy, color) in [(-1., C::TRANSPARENT), (0., col), (1., C::TRANSPARENT)] {
                mesh.colored_vertex(p + vec2(0., dy), color);
            }
            if k > 0 {
                for n in [k * 3, k * 3 + 1] {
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
    r: Rect,
    c: Colors,
    state: &UiState,
    out: &mut Vec<UiCommand>,
) {
    let s = &state.settings;
    let st = &state.status;
    let mut button = r;
    if st.recording {
        let w = r.height().min(42.);
        let mut x = r.left();
        let mut group = ["record", "pause", "mark"];
        group.sort_by_key(|key| s.order.iter().position(|k| k == key).unwrap_or(usize::MAX));
        for id in group {
            let width = if id == "record" { r.width() - 2. * (w + 8.) } else { w };
            let side = Rect::from_min_size(pos2(x, r.top()), vec2(width, r.height()));
            x += width + 8.;
            let (glyph, action, key, desc) = match id {
                "record" => {
                    button = side;
                    continue;
                }
                "pause" => (
                    if st.paused { "play" } else { "pause" },
                    Cmd::Pause,
                    &s.keys[2],
                    if st.paused { "Продолжить" } else { "Пауза" },
                ),
                _ => ("flag", Cmd::Mark, &s.keys[3], "Добавить метку"),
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
    if act.key(&s.keys[1]).draw(ui, button, c, "record").clicked() {
        out.push(UiCommand::Capture(Cmd::Record));
    }
}

pub fn render(
    app: &mut VoidUi,
    ui: &mut Ui,
    state: &UiState,
    _accent: C,
    out: &mut Vec<UiCommand>,
) {
    let s = &state.settings;
    let cfg = state.live.as_ref().unwrap_or(s);
    let st = &state.status;
    let c = colors(&s.theme, &s.accent);
    let small = ui.ctx().content_rect().height() < 620. || ui.available_width() < 610.;
    let pad = if small { 18. } else { 24. };
    let (r, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), if small { 61. } else { 72. }),
        Sense::hover(),
    );
    design::shell(ui, r, c);
    let picker = Rect::from_center_size(r.center(), vec2(r.width() - 2. * pad, 38.));
    source(ui, picker, c, app, state, out, false);
    ui.add_space(3.);
    for recording in [s.primary == "record", s.primary != "record"] {
        let h = match (recording, small) {
            (true, true) => 78.,
            (true, false) => 104.,
            (false, true) => 211.,
            _ => 272.,
        };
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        design::shell(ui, r, c);
        let left = r.left() + pad;
        let right = r.right() - pad;
        let top = r.top() + if small { 27. } else { 38. };
        let f = if small { 16. } else { 18. };
        if recording {
            let side = s.position == "left";
            let w = if st.recording { 295. } else { 192. };
            let start = if side { right - 159. } else { left };
            icon(
                ui.painter(),
                pos2(start + 11., top),
                "record",
                22.,
                if st.recording { RED } else { c.accent },
            );
            label(ui, pos2(start + 32., top), Align2::LEFT_CENTER, "Запись видео", f, true, c.fg);
            label(
                ui,
                pos2(start + 32., top + if small { 23. } else { 28. }),
                Align2::LEFT_CENTER,
                &format_duration_hhmmss(st.elapsed),
                f,
                true,
                if st.recording { RED } else { c.sub },
            );
            let actions = Rect::from_center_size(
                pos2(if side { left + w / 2. } else { right - w / 2. }, r.center().y),
                vec2(w, if small { 40. } else { 44. }),
            );
            record_actions(ui, actions, c, state, out);
        } else {
            if s.theme != "minimal" {
                design::glass(ui, r, c.accent.gamma_multiply(0.08), C::TRANSPARENT, c.radius);
                ribbon(ui, r, c.accent);
            }
            icon(ui.painter(), pos2(left + 11., top), "replay", 22., c.accent);
            label(
                ui,
                pos2(left + 32., top),
                Align2::LEFT_CENTER,
                "Мгновенный повтор",
                f,
                true,
                c.fg,
            );
            let pos = pos2(left, r.top() + if small { 74. } else { 98. });
            let timer = label(
                ui,
                pos,
                Align2::LEFT_CENTER,
                &format_duration_mmss(st.seconds),
                if small { 38. } else { 46. },
                true,
                c.fg,
            );
            let duration = format_duration_mmss(cfg.before as f64);
            label(
                ui,
                pos2(timer.right() + 12., pos.y + 11.),
                Align2::LEFT_CENTER,
                &format!("из {duration} в буфере"),
                14.,
                false,
                c.sub,
            );
            let p = Rect::from_min_size(
                pos2(left, r.top() + if small { 106. } else { 139. }),
                vec2(right - left, 7.),
            );
            design::meter(
                ui,
                p,
                (st.seconds / cfg.before.max(1) as f64).clamp(0., 1.) as f32,
                80,
                c.accent,
                c.fg.gamma_multiply(0.14),
            );
            let bh = if small { 40. } else { 44. };
            let y = r.bottom() - if small { 83. } else { 102. };
            let x = if s.position == "left" { left } else { right - 394. };
            let a = Rect::from_min_size(pos2(x, y), vec2(184., bh));
            let b = Rect::from_min_size(pos2(x + 194., y), vec2(200., bh));
            let (a, b) = if s.order.iter().position(|k| k == "clip").unwrap_or(usize::MAX)
                < s.order.iter().position(|k| k == "replay").unwrap_or(usize::MAX)
            {
                (b, a)
            } else {
                (a, b)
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
            .draw(ui, a, c, "replay")
            .clicked()
            {
                out.push(UiCommand::Capture(Cmd::Replay));
            }
            clip_action(ui, b, c, state, out);
            let line = if on {
                format!(
                    "Повтор включён. Клавиша {} сохранит последние {} с игры.",
                    s.keys[0], cfg.before
                )
            } else {
                "Пока повтор включён, NVENC работает в фоне. При 30 кадр/с нагрузка ниже."
                    .to_owned()
            };
            design::clipped(
                ui,
                Rect::from_center_size(
                    pos2(r.center().x, r.bottom() - if small { 24. } else { 36. }),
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
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 34.), Sense::hover());
    let mut box1 = r;
    box1.max.x = r.left() + if small { 195. } else { 220. };
    let mut box2 = box1;
    box2.min.x = box1.right() + 6.;
    box2.max.x = box2.min.x + 160.;
    let mut box3 = r;
    box3.min.x = box2.right() + 6.;
    if Action::new(&format!("{}p · {} кадр/с · {} Мбит/с", cfg.height, cfg.fps, cfg.mbps), "tune")
        .kind(Kind::Ghost)
        .draw(ui, box1, c, "profile")
        .clicked()
    {
        app.tab = Tab::Quality;
    }
    let eco = s.fps == 60;
    if Action::new(if eco { "Экономный · 1080p30" } else { "Обычный · 1080p60" }, "")
        .kind(Kind::Tinted)
        .draw(ui, box2, c, "fps")
        .clicked()
    {
        let mut next = s.clone();
        next.fps = if eco { 30 } else { 60 };
        next.height = 1080;
        next.width = 1920;
        if next.fast_nvenc && next.mbps == 25 {
            next.mbps = 20;
        }
        next.fast_nvenc = false;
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
        ui.colored_label(RED, format!("Пропущено кадров — {}", st.drops));
    }
    if state.free_bytes.is_some_and(|b| b < 2_147_483_648) {
        ui.colored_label(RED, "На диске осталось менее 2 ГБ.");
    }
}
