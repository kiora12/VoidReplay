//! Opt-in frame pacing and track information for the open clip.
use super::{Action, ClipPlayer, Colors, Kind, Playback, PlayerCommand, UiCommand};
use crate::locale::tr;
use crate::{ClipCheck, ImageCheck};
use egui::{Rect, Ui, vec2};
use std::time::Instant;
use void_core::TrackId;

pub(super) fn track_name(p: &Playback, index: u32) -> String {
    let unknown = || format!("Дорожка {}", index.saturating_add(1));
    let ClipCheck::Ready(info) = &p.check else {
        return unknown();
    };
    // Never infer a role from channel count or from the order in an external file.
    if p.tracks != info.audio_tracks {
        return unknown();
    }
    let id = usize::try_from(index).ok().and_then(|i| info.roles.get(i)).copied().flatten();
    match id {
        Some(TrackId::Mix) => "Общий микс".into(),
        Some(TrackId::Game) => "Игра / ПК".into(),
        Some(TrackId::Mic) => "Микрофон".into(),
        Some(TrackId::Chat) => "Чат".into(),
        _ => unknown(),
    }
}

pub(super) fn toggle(
    ui: &Ui,
    row: Rect,
    player: &mut ClipPlayer,
    p: &Playback,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    let (title, width) = if row.width() >= 554. { ("Плавность", 137.) } else { ("", 34.) };
    let r =
        Rect::from_center_size(row.right_center() - vec2(176. + width / 2., 0.), vec2(width, 32.));
    if Action::new(title, "activity")
        .kind(if player.show_check { Kind::Tinted } else { Kind::Ghost })
        .draw(ui, r, c, "clip-check")
        .on_hover_text(tr(ui, "Проверить интервалы между кадрами в этом файле"))
        .clicked()
    {
        player.show_check = !player.show_check;
        if player.show_check && matches!(p.check, ClipCheck::Unchecked | ClipCheck::Failed(_)) {
            commands.push(UiCommand::Player(PlayerCommand::Inspect));
        }
    }
}

fn jump(ui: &mut Ui, player: &mut ClipPlayer, at: f64, commands: &mut Vec<UiCommand>) {
    if at < player.clip.duration && ui.button(tr(ui, format!("К моменту {at:.2} с"))).clicked()
    {
        player.position = (at - 0.5).max(0.);
        player.pending_seek = Some(Instant::now());
        commands.push(UiCommand::Player(PlayerCommand::Seek(player.seek_time())));
    }
}

fn motion(ui: &mut Ui, player: &mut ClipPlayer, check: &ImageCheck, commands: &mut Vec<UiCommand>) {
    ui.add_space(6.);
    let caption = match check {
        ImageCheck::Running => {
            ui.weak(tr(ui, "Сравниваю кадры рядом с текущим моментом…"));
            return;
        }
        ImageCheck::Unchecked => {
            ui.weak(tr(ui, "Если время идёт, а картинка стоит, проверьте сами кадры."));
            "Проверить изображение"
        }
        ImageCheck::Ready { from, to, still_at, still_secs } => {
            ui.horizontal_wrapped(|ui| {
                ui.weak(tr(ui, format!("Кадры с {from:.1} до {to:.1} с")));
                if *still_secs >= 1. {
                    ui.label(tr(ui, format!("Почти без движения {still_secs:.1} с")));
                    jump(ui, player, *still_at, commands);
                } else {
                    ui.label(tr(ui, "Пауз изображения от 1 с не найдено"));
                }
            });
            ui.weak(tr(
                ui,
                "Оценка по 8 кадрам в секунду. Неподвижное меню тоже может попасть в результат.",
            ));
            if player.clip.duration <= 32. {
                return;
            }
            "Проверить у курсора"
        }
        ImageCheck::Failed(message) => {
            ui.weak(tr(ui, message));
            "Проверить изображение ещё раз"
        }
    };
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr(ui, caption)).clicked() {
            commands.push(UiCommand::Player(PlayerCommand::InspectFrames));
        }
        ui.weak(tr(ui, "До 32 с вокруг текущего кадра"));
    });
}

pub(super) fn details(
    ui: &mut Ui,
    player: &mut ClipPlayer,
    p: &Playback,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    if !player.show_check {
        return;
    }
    ui.add_space(8.);
    egui::Frame::new().inner_margin(10).corner_radius(12).fill(c.accent.gamma_multiply(0.08)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            match &p.check {
                ClipCheck::Unchecked | ClipCheck::Running => {
                    ui.label(tr(ui, "Сверяю метки времени в файле…"));
                }
                ClipCheck::Failed(text) => {
                    ui.colored_label(c.sub, tr(ui, text));
                    if ui.button(tr(ui, "Повторить проверку")).clicked() {
                        commands.push(UiCommand::Player(PlayerCommand::Inspect));
                    }
                }
                ClipCheck::Ready(info) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            c.accent,
                            egui::RichText::new(format!("{:.2} FPS", info.fps)).strong(),
                        );
                        ui.label(tr(
                            ui,
                            format!(
                                "{} × {}  ·  Аудиодорожек {}",
                                info.size[0], info.size[1], info.audio_tracks
                            ),
                        ));
                    });
                    if info.partial {
                        ui.weak(tr(ui, format!("Проверены первые {:.1} с видео.", info.span)));
                    }
                    ui.add_space(4.);
                    ui.label(tr(
                        ui,
                        format!(
                            "99% интервалов до {:.2} мс  ·  Дольше 50 мс — {}",
                            info.p99_ms, info.gaps
                        ),
                    ));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(ui, format!("Максимум {:.2} мс", info.longest_ms)));
                        ui.push_id("timing", |ui| jump(ui, player, info.longest_at, commands));
                    });
                    ui.add_space(4.);
                    motion(ui, player, &info.images, commands);
                }
            }
        },
    );
    ui.add_space(6.);
}
