//! Per-game choices live separately from global capture preferences.
use super::quality::{field, hint, range, row, title};
use crate::locale::tr;
use crate::{
    UiState,
    design::{card, toggle},
    theme::Colors,
};
use egui::{Button, RichText, Ui};
use void_core::{
    Settings,
    games::{Detection, GameProfile, GameVideo},
};

fn name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn list(ui: &mut Ui, state: &UiState, c: Colors, cfg: &Settings) -> Option<String> {
    let id = ui.scope_id().with("profile-target");
    let last = ui.data(|d| d.get_temp::<String>(id));
    let live = super::home::selected_source(state).filter(|s| !s.monitor && !s.path.is_empty());
    let mut selected = last
        .or_else(|| live.map(|s| s.path.clone()))
        .or_else(|| cfg.game_profiles.first().map(|p| p.path.clone()));
    let label = selected
        .as_deref()
        .map_or_else(|| tr(ui, "Выберите игру из открытых окон"), |s| name(s).to_owned());
    field(ui, c, "profiles-game", &label, |ui| {
        if !cfg.game_profiles.is_empty() {
            ui.small(tr(ui, "Сохранённые профили"));
            for rule in &cfg.game_profiles {
                if ui
                    .add(
                        Button::selectable(
                            selected.as_deref() == Some(&rule.path),
                            name(&rule.path),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&rule.path)
                    .clicked()
                {
                    selected = Some(rule.path.clone());
                }
            }
            ui.separator();
        }
        ui.small(tr(ui, "Открытые приложения"));
        let mut paths = Vec::<&str>::new();
        for s in &state.sources {
            if s.monitor
                || s.path.is_empty()
                || cfg.game_profiles.iter().any(|p| p.matches(&s.path))
                || paths.iter().any(|p| p.eq_ignore_ascii_case(&s.path))
            {
                continue;
            }
            paths.push(&s.path);
            if ui
                .add(Button::selectable(selected.as_deref() == Some(&s.path), &s.exe).truncate())
                .on_hover_text(&s.path)
                .clicked()
            {
                selected = Some(s.path.clone());
            }
        }
        if paths.is_empty() {
            ui.weak(tr(ui, "Запустите игру и обновите список."));
        }
    });
    if let Some(path) = &selected {
        ui.data_mut(|d| d.insert_temp(id, path.clone()));
    }
    selected
}

fn detection(ui: &mut Ui, c: Colors, policy: &mut Detection) {
    let options = [
        (Detection::Default, "Как обычно"),
        (Detection::Include, "Считать игрой"),
        (Detection::Exclude, "Исключить"),
    ];
    let label = options.iter().find(|(k, _)| k == policy).map_or("", |(_, s)| *s);
    row(
        ui,
        192.,
        |ui| {
            ui.label(tr(ui, "Автоопределение"));
        },
        |ui| {
            field(ui, c, "game-rule", &tr(ui, label), |ui| {
                for (p, s) in options {
                    ui.selectable_value(policy, p, tr(ui, s));
                }
            });
        },
    );
    if *policy == Detection::Include {
        hint(
            ui,
            c,
            "Разрешён только этот путь. Системные окна, браузеры и Discord остаются исключены.",
        );
    }
}

fn video(ui: &mut Ui, c: Colors, data: &mut GameVideo) {
    ui.horizontal_wrapped(|ui| {
        for h in [720, 1080] {
            ui.selectable_value(&mut data.height, h, format!("{h}p"));
        }
        ui.separator();
        for fps in [30, 60, 120] {
            ui.selectable_value(&mut data.fps, fps, tr(ui, format!("{fps} кадр/с")));
        }
    });
    row(
        ui,
        ui.available_width() * 0.62,
        |ui| {
            ui.label(tr(ui, "Битрейт"));
        },
        |ui| {
            range(ui, c, &mut data.mbps, 5..=80, " Мбит/с", 85.);
        },
    );
    row(
        ui,
        ui.available_width() * 0.62,
        |ui| {
            ui.label(tr(ui, "Длина клипа"));
        },
        |ui| {
            range(ui, c, &mut data.before, 1..=90, " с", 61.);
        },
    );
    row(
        ui,
        43.,
        |ui| {
            ui.label(tr(ui, "Ускоренное кодирование"));
        },
        |ui| {
            toggle(ui, &mut data.fast, c.accent);
        },
    );
    if data.fps == 120 {
        hint(
            ui,
            c,
            "120 кадр/с увеличивают нагрузку. Фактическая частота зависит от игры и кодировщика.",
        );
    }
}

pub(super) fn render(
    ui: &mut Ui,
    state: &UiState,
    c: Colors,
    cfg: &mut Settings,
    commands: &mut Vec<crate::UiCommand>,
) -> bool {
    title(ui, "Профили игр");
    let mut changed = false;
    card(ui, c, |ui| {
        ui.spacing_mut().item_spacing.y = 6.;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr(ui, "Настройки для одной игры")).strong());
            if ui.small_button(tr(ui, "Обновить список")).clicked() {
                commands.push(crate::UiCommand::Refresh);
            }
        });
        let Some(path) = list(ui, state, c, cfg) else {
            hint(ui, c, "Выберите игру один раз. VOID запомнит её по пути к программе.");
            return;
        };
        ui.add(egui::Label::new(RichText::new(&path).size(12.).color(c.sub)).truncate())
            .on_hover_text(&path);
        let index = cfg.game_profiles.iter().position(|p| p.matches(&path));
        if index.is_none() && cfg.game_profiles.len() >= GameProfile::LIMIT {
            hint(ui, c, "Достигнут лимит профилей. Удалите ненужные настройки.");
            return;
        }
        let mut rule = index.and_then(|i| cfg.game_profiles.get(i)).map_or_else(
            || GameProfile { path: path.clone(), detection: Detection::Default, video: None },
            Clone::clone,
        );
        let original = rule.clone();
        ui.push_id(&path,|ui|{
            detection(ui,c,&mut rule.detection);
            ui.separator();
            let mut custom=rule.video.is_some();
            row(ui,43.,|ui|{ui.label(tr(ui,"Свои настройки видео"));},|ui|{
                if toggle(ui,&mut custom,c.accent){rule.video=custom.then(||GameVideo::from(&*cfg));}
            });
            if let Some(data)=&mut rule.video {video(ui,c,data);}
            if cfg.potato {
                hint(ui,c,"Сейчас действует Potato Mode. Выключите его, чтобы использовать профиль игры.");
            } else {
                hint(ui,c,"Применяется при следующем захвате окна игры, в том числе через автоопределение. Для монитора действуют общие настройки.");
            }
            if index.is_some() && ui.small_button(tr(ui,"Сбросить профиль игры")).clicked() {
                rule.video=None;
                rule.detection=Detection::Default;
            }
        });
        if rule != original {
            if let Some(i) = index {
                if rule.detection == Detection::Default && rule.video.is_none() {
                    cfg.game_profiles.remove(i);
                } else if let Some(item) = cfg.game_profiles.get_mut(i) {
                    *item = rule;
                }
            } else {
                cfg.game_profiles.push(rule);
            }
            changed = true;
        }
    });
    changed
}
