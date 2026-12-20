//! Native mixer for the combined AAC track and optional separate tracks.

use super::quality::{choice, field, hint, range, row, title};
use crate::{
    UiCommand, UiState,
    design::{card, toggle},
    icons::icon,
    theme::{self, Colors},
};
use egui::{Color32, Frame, RichText, Sense, Ui, vec2};
use std::collections::HashSet;
use void_core::Settings;

const PRESETS: [[i32; 3]; 3] = [[128, 64, 96], [192, 96, 128], [320, 128, 192]];
const RATES: [i32; 8] = [64, 96, 128, 160, 192, 224, 256, 320];

fn presets(ui: &mut Ui, c: Colors, cfg: &mut Settings) -> bool {
    let mut changed = false;
    let enabled = cfg.audio != "off";
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 7.;
        title(ui, "Качество звука");
        hint(
            ui,
            c,
            if cfg.separate {
                "Микс и игра / микрофон / чат, кбит/с"
            } else {
                "Битрейт общего микса AAC"
            },
        );
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                let width =
                    (-2_f32).mul_add(ui.spacing().item_spacing.x, ui.available_width()) / 3.;
                for rates in PRESETS {
                    let [mix, mic, chat] = rates;
                    let (text, selected) = if cfg.separate {
                        (format!("{mix} / {mic} / {chat}"), cfg.bitrates == rates)
                    } else {
                        (format!("{mix} кбит/с"), cfg.bitrates[0] == mix)
                    };
                    if choice(ui, c, &text, selected, width, 38.) {
                        if cfg.separate {
                            cfg.bitrates = rates;
                        } else {
                            cfg.bitrates[0] = mix;
                        }
                        changed = true;
                    }
                }
            });
        });
        ui.add_space(2.);
        ui.separator();
        let description = if !enabled {
            "Чтобы добавить звук, выберите источник в микшере."
        } else if cfg.separate {
            "Сохраняются общий стереомикс и дорожки включённых источников."
        } else {
            "Все включённые источники сводятся в одну стереодорожку."
        };
        row(
            ui,
            43.,
            |ui| {
                ui.label(RichText::new("Раздельные дорожки").monospace());
                hint(ui, c, description);
            },
            |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    changed |= toggle(ui, &mut cfg.separate, c.accent);
                });
            },
        );
    });
    changed
}

fn route(cfg: &mut Settings, mode: &str) {
    mode.clone_into(&mut cfg.audio);
    if mode != "game" {
        cfg.chat = 0;
    }
    if mode == "off" {
        cfg.mic.clear();
    }
}

fn audio_source(ui: &mut Ui, c: Colors, cfg: &mut Settings, monitor: bool) -> bool {
    let modes = [("game", "Звук игры"), ("system", "Весь звук Windows"), ("off", "Без звука")];
    let selected = modes
        .iter()
        .find(|(id, _)| *id == cfg.audio)
        .map_or("Выберите источник", |(_, text)| *text);
    let mut changed = false;
    field(ui, c, "mix-source", selected, |ui| {
        for (id, text) in modes {
            ui.add_enabled_ui(!monitor || id != "game", |ui| {
                if ui.selectable_label(cfg.audio == id, text).clicked() {
                    route(cfg, id);
                    changed = true;
                }
            });
        }
    });
    changed
}

fn mic_source(ui: &mut Ui, c: Colors, cfg: &mut Settings, state: &UiState) -> bool {
    let mut changed = false;
    let selected = if cfg.mic.is_empty() {
        "Выключен"
    } else {
        state
            .mics
            .iter()
            .find(|m| m.id == cfg.mic)
            .map_or("Устройство недоступно", |m| m.name.as_str())
    };
    ui.add_enabled_ui(cfg.audio != "off", |ui| {
        field(ui, c, "mic-source", selected, |ui| {
            if ui.selectable_label(cfg.mic.is_empty(), "Выключен").clicked() {
                cfg.mic.clear();
                changed = true;
            }
            for mic in &state.mics {
                if ui
                    .selectable_label(mic.id == cfg.mic, &mic.name)
                    .on_hover_text(&mic.name)
                    .clicked()
                {
                    cfg.mic.clone_from(&mic.id);
                    changed = true;
                }
            }
        });
    });
    changed
}

fn chat_source(ui: &mut Ui, c: Colors, cfg: &mut Settings, state: &UiState, game_pid: u32) -> bool {
    let mut changed = false;
    let selected = if cfg.chat == 0 {
        "Выключен"
    } else {
        state
            .sources
            .iter()
            .find(|s| s.pid == cfg.chat && !s.monitor && s.pid != game_pid)
            .map_or("Процесс недоступен", |s| s.name.as_str())
    };
    ui.add_enabled_ui(cfg.audio == "game", |ui| {
        field(ui, c, "chat-source", selected, |ui| {
            changed |= ui.selectable_value(&mut cfg.chat, 0, "Выключен").changed();
            let mut seen = HashSet::from([0, game_pid]);
            for src in &state.sources {
                if !src.monitor && seen.insert(src.pid) {
                    let label = format!("{} · {}", src.name, src.pid);
                    changed |= ui
                        .selectable_value(&mut cfg.chat, src.pid, &label)
                        .on_hover_text(&label)
                        .changed();
                }
            }
        });
    });
    changed
}

fn meter(ui: &mut Ui, c: Colors, percent: i32) {
    let value = u8::try_from(percent.clamp(0, 100)).unwrap_or(0);
    let color = match value {
        90.. => theme::RED,
        70.. => Color32::from_rgb(255, 184, 97),
        _ => theme::LIVE,
    };
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 4.), Sense::hover());
    ui.painter().rect_filled(r, 2., theme::mix(c.bg, c.fg, 0.032));
    if value != 0 {
        let mut fill = r;
        fill.set_width(r.width() * f32::from(value) / 100.);
        ui.painter().rect_filled(fill, 2., color);
    }
    response.on_hover_text(format!("Пиковый уровень {value}%"));
}

fn channel(ui: &mut Ui, c: Colors, cfg: &mut Settings, i: usize, enabled: bool, peak: i32) -> bool {
    let mut changed = false;
    let use_rate = i == 0 || cfg.separate;
    let Some(volume) = cfg.volumes.get_mut(i) else {
        return false;
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            let rate_width = if use_rate { 118. } else { 0. };
            let w = (ui.available_width() - rate_width).max(1.);
            ui.allocate_ui(vec2(w, 36.), |ui| {
                ui.set_width(w);
                changed |= range(ui, c, volume, 0..=150, "%", 48.);
            });
            if use_rate && let Some(rate) = cfg.bitrates.get_mut(i) {
                field(ui, c, "rate", &format!("{rate} кбит/с"), |ui| {
                    for value in RATES {
                        changed |=
                            ui.selectable_value(rate, value, format!("{value} кбит/с")).changed();
                    }
                });
            }
        });
    });
    meter(ui, c, peak);
    changed
}

pub fn render(ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let mut cfg = state.settings.clone();
    let c = theme::colors(&cfg.theme, &cfg.accent);
    let captured = state.sources.iter().find(|v| v.id == cfg.source);
    let monitor = cfg.source.starts_with("m:") || captured.is_some_and(|s| s.monitor);
    let game_pid = captured.map_or(0, |s| s.pid);
    let mut changed = presets(ui, c, &mut cfg);
    ui.add_space(8.);
    title(ui, "Микшер");
    if cfg.separate && cfg.audio != "off" {
        let amber = if c.fg == theme::INK {
            Color32::from_rgb(132, 68, 8)
        } else {
            Color32::from_rgb(255, 194, 136)
        };
        Frame::new().corner_radius(11).inner_margin(12).fill(amber.gamma_multiply(0.08)).show(ui,|ui|{
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Громкость меняется только в общем миксе. Отдельные дорожки записываются даже при 0%. Чтобы не записывать микрофон, выберите «Выключен» до начала захвата.").color(amber).size(13.));
        });
    }
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 8.;
        for (i, (name, glyph)) in
            [("Звук игры или системы", "wave"), ("Микрофон", "mic"), ("Голосовой чат", "chat")]
                .into_iter()
                .enumerate()
        {
            if i != 0 {
                ui.add_space(5.);
                ui.separator();
                ui.add_space(3.);
            }
            ui.push_id(("mixer", i), |ui| {
                row(
                    ui,
                    ui.available_width() * 0.54,
                    |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(20., 20.), Sense::hover());
                            icon(ui.painter(), r.center(), glyph, 18., c.sub);
                            ui.label(RichText::new(name).monospace());
                        });
                    },
                    |ui| {
                        changed |= match i {
                            0 => audio_source(ui, c, &mut cfg, monitor),
                            1 => mic_source(ui, c, &mut cfg, state),
                            _ => chat_source(ui, c, &mut cfg, state, game_pid),
                        };
                    },
                );
                let enabled = match i {
                    0 => cfg.audio != "off",
                    1 => cfg.audio != "off" && !cfg.mic.is_empty(),
                    _ => cfg.audio == "game" && cfg.chat != 0,
                };
                let peak = state.status.peaks.get(i).copied().unwrap_or(0);
                changed |= channel(ui, c, &mut cfg, i, enabled, peak);
            });
        }
    });
    hint(
        ui,
        c,
        "Ползунки меняют громкость общего микса. 100% сохраняет исходный уровень. Индикаторы работают во время захвата.",
    );
    match cfg.audio.as_str() {
        "system" => hint(ui, c, "Общий звук Windows уже включает голосовой чат."),
        "game" => hint(
            ui,
            c,
            "Для чата выберите отдельное окно приложения. Его звук добавится в общий микс.",
        ),
        _ => {}
    }
    if changed {
        commands.push(UiCommand::UpdateSettings(Box::new(cfg)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routes_cannot_duplicate_chat_or_silently_restart_the_mic() {
        let mut cfg = Settings { mic: "maono".into(), chat: 123, ..Settings::default() };
        route(&mut cfg, "system");
        assert_eq!(cfg.chat, 0);
        assert_eq!(cfg.mic, "maono");
        route(&mut cfg, "off");
        route(&mut cfg, "game");
        assert_eq!(cfg.mic, "");
    }
}
