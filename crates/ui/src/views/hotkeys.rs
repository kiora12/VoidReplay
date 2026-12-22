//! Keyboard shortcuts and the native binding recorder.
use crate::locale::tr;
use egui::{
    Align, Align2, Color32, Context, FontId, Frame, Key, Modal, Rect, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, vec2,
};
use void_core::{Settings, parse_key, validate_keys};

use crate::{
    UiCommand, UiState, VoidUi,
    design::{Action, Kind, card, clipped, hit, label, toggle},
    icons::icon,
    theme::{Colors, RED, colors},
};

const ACTIONS: [&str; 5] = [
    "Сохранить клип",
    "Начать или завершить запись",
    "Пауза и продолжение",
    "Добавить метку",
    "Открыть или закрыть оверлей",
];

const KEY_OPTIONS: &[&str] = &[
    "PgDn",
    "PgUp",
    "Home",
    "End",
    "Insert",
    "Delete",
    "Space",
    "Backspace",
    "Up",
    "Down",
    "Left",
    "Right",
    "Pause",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "H",
    "I",
    "J",
    "K",
    "L",
    "M",
    "N",
    "O",
    "P",
    "Q",
    "R",
    "S",
    "T",
    "U",
    "V",
    "W",
    "X",
    "Y",
    "Z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
];

#[derive(Debug, Clone)]
pub(crate) struct HotkeyEditor {
    index: usize,
    modifiers: [bool; 3],
    key: String,
    listening: bool,
    error: Option<String>,
}

impl HotkeyEditor {
    fn from_binding(index: usize, raw: &str) -> Self {
        let mut modifiers = [false; 3];
        let mut key = String::new();
        for part in raw.split('+') {
            match part {
                "Ctrl" => modifiers[0] = true,
                "Alt" => modifiers[1] = true,
                "Shift" => modifiers[2] = true,
                other => other.clone_into(&mut key),
            }
        }
        Self { index, modifiers, key, listening: true, error: None }
    }

    fn formatted(&self) -> String {
        let [ctrl, alt, shift] = self.modifiers;
        format!(
            "{}{}{}{}",
            if ctrl { "Ctrl+" } else { "" },
            if alt { "Alt+" } else { "" },
            if shift { "Shift+" } else { "" },
            self.key
        )
    }

    fn listen(&mut self, ctx: &Context) {
        if !self.listening || egui::Popup::is_any_open(ctx) {
            return;
        }
        let captured = ctx.input_mut(|input| {
            let mut found = None;
            input.events.retain(|event| {
                    let egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    } = event
                    else {
                        return true;
                    };
                    let key = physical_key.unwrap_or(*key);
                    match key {
                        Key::Escape
                        | Key::Enter
                        | Key::Tab
                        | Key::ShiftLeft
                        | Key::ShiftRight
                        | Key::ControlLeft
                        | Key::ControlRight
                        | Key::AltLeft
                        | Key::AltRight => true,
                        _ if found.is_some() => true,
                        _ => {
                            found = Some((key, *modifiers));
                            false
                        }
                    }
                });
            found
        });
        if let Some((key, mods)) = captured {
            let name = match key {
                Key::PageDown => "PgDn",
                Key::PageUp => "PgUp",
                other => other.name(),
            };
            if !KEY_OPTIONS.contains(&name) || mods.mac_cmd {
                self.error = Some(
                    if key == Key::F12 {
                        "F12 зарезервирована Windows. Выберите другую клавишу."
                    } else {
                        "Эта клавиша недоступна. Выберите другую из списка."
                    }
                    .into(),
                );
                return;
            }
            self.modifiers = [mods.ctrl, mods.alt, mods.shift];
            name.clone_into(&mut self.key);
            self.manual();
        }
    }

    fn manual(&mut self) {
        self.listening = false;
        self.error = None;
    }

    fn validate(&self, settings: &Settings) -> Result<Settings, String> {
        if let Some(err) = &self.error {
            return Err(err.clone());
        }
        let mut next = settings.clone();
        let key = self.formatted();
        let parsed = parse_key(&key).map_err(|e| e.to_string())?;
        for (index, (current, action)) in next.keys.iter().zip(ACTIONS).enumerate() {
            if index != self.index && parse_key(current) == Ok(parsed) {
                return Err(format!("Уже назначено для действия «{action}»."));
            }
        }
        let entry = next.keys.get_mut(self.index).ok_or("Выберите действие")?;
        *entry = key;
        validate_keys(&next.keys).map_err(|e| e.to_string())?;
        Ok(next)
    }
}

fn draw_binding(ui: &Ui, rect: Rect, raw: &str, c: Colors, hovered: bool) {
    let fill = if hovered { c.accent.gamma_multiply(0.14) } else { c.field };
    ui.painter().rect(
        rect,
        11,
        fill,
        Stroke::new(1., if hovered { c.accent } else { c.line }),
        StrokeKind::Inside,
    );
    let mut parts: Vec<_> = raw
        .split('+')
        .map(|part| {
            let text = ui.painter().layout_no_wrap(part.to_owned(), FontId::monospace(12.5), c.fg);
            (part, text.size().x + 12.)
        })
        .collect();
    // Keycaps on a Latin keyboard form one left-to-right shortcut.
    if crate::locale::rtl(ui.ctx()) {
        parts.reverse();
    }
    let width = parts.iter().map(|(_, w)| w + 4.).sum::<f32>() - 4.;
    if width > rect.width() - 8. {
        clipped(ui, rect.shrink2(vec2(10., 0.)), raw, 12., true, c.fg);
        return;
    }
    let mut x = rect.center().x - width / 2.;
    for (part, w) in parts {
        let key = Rect::from_center_size(egui::pos2(x + w / 2., rect.center().y), vec2(w, 23.));
        ui.painter().rect_filled(key, 6, c.fg.gamma_multiply(0.095));
        label(ui, key.center(), Align2::CENTER_CENTER, part, 12.5, true, c.fg);
        x += w + 4.;
    }
}

fn global_toggle(ui: &mut Ui, c: Colors, cfg: &mut Settings, live: Option<&Settings>) -> bool {
    let mut changed = false;
    card(ui, c, |ui| {
        ui.horizontal(|ui| {
            let (info, _) = ui.allocate_exact_size(
                vec2((ui.available_width() - ui.spacing().item_spacing.x - 42.).max(0.), 38.),
                Sense::hover(),
            );
            let monitor = live.unwrap_or(cfg).source.starts_with("m:");
            let title = if monitor {
                "Глобальные клавиши для окна игры"
            } else {
                "Глобальные клавиши"
            };
            label(ui, info.min, Align2::LEFT_TOP, title, 14., true, c.fg);
            let note = if monitor {
                "Для монитора и оверлея всегда действуют во всех окнах."
            } else if cfg.global {
                "При выбранной игре клавиши записи действуют в любых окнах."
            } else {
                "Запись — в выбранной игре. Вызов оверлея работает везде."
            };
            clipped(
                ui,
                Rect::from_min_size(info.min + vec2(0., 20.), vec2(info.width(), 18.)),
                note,
                13.,
                false,
                c.sub,
            );
            changed = toggle(ui, &mut cfg.global, c.accent);
        });
    });
    changed
}

pub fn render(ui_state: &mut VoidUi, ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let mut cfg = state.settings.clone();
    let c = colors(&cfg.theme, &cfg.accent);
    let mut changed = false;
    ui.spacing_mut().item_spacing.y = 0.;
    changed |= global_toggle(ui, c, &mut cfg, state.live.as_ref());
    ui.add_space(14.);
    let (title, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
    label(
        ui,
        title.left_center() + vec2(2., 0.),
        Align2::LEFT_CENTER,
        "Назначения",
        16.,
        true,
        c.fg,
    );
    let reset = Rect::from_center_size(title.right_center() - vec2(62., 0.), vec2(124., 32.));
    if Action::new("Сбросить", "refresh")
        .kind(Kind::Ghost)
        .draw(ui, reset, c, "reset-shortcuts")
        .on_hover_text(tr(ui, "Вернуть сочетания по умолчанию"))
        .clicked()
    {
        cfg.keys = Settings::default().keys;
        changed = true;
    }
    ui.add_space(4.);
    Frame::new()
        .fill(c.card)
        .corner_radius(c.radius)
        .inner_margin(egui::Margin::symmetric(25, 1))
        .show(ui, |ui| {
            for (idx, (action, current)) in ACTIONS.iter().zip(&cfg.keys).enumerate() {
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 64.), Sense::hover());
                let response = hit(ui, row, ("edit-hotkey", idx), true);
                let width = if current.len() > 12 { 200. } else { 138. };
                let field = Rect::from_center_size(
                    row.right_center() - vec2(width / 2., 0.),
                    vec2(width, 40.),
                );
                if idx > 0 {
                    ui.painter().hline(row.x_range(), row.top(), Stroke::new(1., c.line));
                }
                clipped(
                    ui,
                    Rect::from_min_max(row.min, row.max - vec2(width + 12., 0.)),
                    action,
                    14.,
                    true,
                    c.fg,
                );
                draw_binding(ui, field, current, c, response.hovered() || response.has_focus());
                if response.on_hover_text(tr(ui, format!("Изменить сочетание {current}"))).clicked()
                {
                    ui_state.hotkey_dialog = Some(HotkeyEditor::from_binding(idx, current));
                    if !state.passive_overlay {
                        commands.push(UiCommand::SetEditingHotkeys(true));
                    }
                }
            }
        });
    ui.add_space(14.);
    ui.label(
        egui::RichText::new(tr(
            ui,
            if state.passive_overlay {
                "Клавиатура остаётся у игры. Составьте сочетание мышью из списка."
            } else {
                "Выберите сочетание, чтобы записать новое с клавиатуры или составить его из списка."
            },
        ))
        .size(13.)
        .color(c.sub),
    );
    if changed {
        commands.push(UiCommand::UpdateSettings(Box::new(cfg)));
    }
}

fn key_selector(editor: &mut HotkeyEditor, ui: &mut Ui, c: Colors) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
    let mut left = row.left();
    let mut changed = false;
    for ((name, width), modifier) in
        [("Ctrl", 53.), ("Alt", 48.), ("Shift", 59.)].into_iter().zip(&mut editor.modifiers)
    {
        let rect = Rect::from_min_size(egui::pos2(left, row.top()), vec2(width, 38.));
        let enabled = *modifier;
        let response = hit(ui, rect, ("modifier", name), true);
        let color = if enabled { c.accent } else { c.fg };
        let line = if enabled || response.hovered() { c.accent } else { c.line };
        ui.painter().rect(
            rect,
            11,
            color.gamma_multiply(if enabled { 0.14 } else { 0.05 }),
            Stroke::new(1., line),
            StrokeKind::Inside,
        );
        label(ui, rect.center(), Align2::CENTER_CENTER, name, 14., true, color);
        if response.clicked() {
            *modifier = !enabled;
            changed = true;
        }
        left += width + 8.;
    }
    if changed {
        editor.manual();
    }
    let rect = Rect::from_min_max(egui::pos2(left, row.top()), row.max);
    let mut child = ui.new_child(
        UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(Align::Center)),
    );
    child.spacing_mut().interact_size.y = 38.;
    child.spacing_mut().combo_width = rect.width();
    let resp = egui::ComboBox::from_id_salt("hotkey-key-select")
        .width(rect.width())
        .height(216.)
        .selected_text(editor.key.clone())
        .icon(move |ui, r, _, open| {
            icon(ui.painter(), r.center(), if open { "up" } else { "down" }, 16., c.fg);
        })
        .show_ui(&mut child, |ui| {
            ui.spacing_mut().interact_size.y = 29.;
            for &name in KEY_OPTIONS {
                if ui.selectable_label(name == editor.key, name).clicked() {
                    name.clone_into(&mut editor.key);
                    editor.manual();
                }
            }
        });
    if resp.response.clicked() {
        editor.manual();
    }
}

fn binding_preview(ui: &mut Ui, editor: &mut HotkeyEditor, c: Colors, passive: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 76.), Sense::hover());
    if passive {
        draw_binding(ui, rect, &editor.formatted(), c, false);
        return;
    }
    let caption = if editor.listening {
        "Нажмите новое сочетание".to_owned()
    } else {
        format!("{} · Записать заново", editor.formatted())
    };
    let listen = Action::new(&caption, "keyboard").kind(Kind::Tinted).draw(ui, rect, c, "listen");
    if editor.listening {
        ui.painter().rect_stroke(
            rect.expand(3.),
            14,
            Stroke::new(1.5, c.accent),
            StrokeKind::Outside,
        );
    }
    if listen.clicked() {
        editor.listening = true;
        editor.error = None;
    }
}

pub fn render_dialog(
    ui_state: &mut VoidUi,
    ctx: &Context,
    state: &UiState,
    commands: &mut Vec<UiCommand>,
) {
    let Some(mut editor) = ui_state.hotkey_dialog.take() else {
        return;
    };
    let title = ACTIONS.get(editor.index).copied().unwrap_or("Клавиша");
    let c = colors(&state.settings.theme, &state.settings.accent);
    let mut cancel = false;
    let mut saved = None;
    // Enter confirms a recorded combination, even if a modifier chip or
    // the record button still has keyboard focus.
    let confirm = !state.passive_overlay
        && !editor.listening
        && !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
    if state.passive_overlay {
        editor.listening = false;
    } else {
        editor.listen(ctx);
    }
    let modal = Modal::new(egui::Id::unique("hotkey-editor"))
        .frame(Frame::window(&ctx.global_style()).inner_margin(24))
        .backdrop_color(Color32::from_rgba_unmultiplied(3, 3, 12, 193))
        .show(ctx, |ui| {
            ui.set_width(390.);
            ui.spacing_mut().item_spacing.y = 0.;
            let (title_row, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
            clipped(
                ui,
                Rect::from_min_max(title_row.min, title_row.max - vec2(48., 0.)),
                title,
                17.,
                true,
                c.fg,
            );
            let close =
                Rect::from_center_size(title_row.right_center() - vec2(19., 0.), vec2(38., 38.));
            cancel |= Action::new("", "close")
                .draw(ui, close, c, "close-hotkey")
                .on_hover_text(tr(ui, "Закрыть"))
                .clicked();
            ui.add_space(20.);
            binding_preview(ui, &mut editor, c, state.passive_overlay);
            ui.add_space(18.);
            ui.label(
                egui::RichText::new(tr(
                    ui,
                    if state.passive_overlay {
                        "Игра получает ввод с клавиатуры. Выберите клавишу и модификаторы мышью."
                    } else {
                        "Выберите из списка или нажмите клавиши. Enter — сохранить, Esc — отменить."
                    },
                ))
                .size(13.)
                .color(c.sub),
            );
            ui.add_space(14.);
            key_selector(&mut editor, ui, c);
            let next = editor.validate(&state.settings);
            if let Err(error) = &next {
                ui.add_space(10.);
                ui.label(egui::RichText::new(tr(ui, error)).size(13.).color(RED));
            }
            ui.add_space(22.);
            let (actions, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
            let save =
                Rect::from_center_size(actions.right_center() - vec2(51., 0.), vec2(102., 38.));
            let back =
                Rect::from_center_size(actions.right_center() - vec2(151., 0.), vec2(80., 38.));
            cancel |= Action::new("Отмена", "").draw(ui, back, c, "cancel-hotkey").clicked();
            let kind = if next.is_ok() { Kind::Primary } else { Kind::Disabled };
            if Action::new("Сохранить", "").kind(kind).draw(ui, save, c, "assign-hotkey").clicked()
                || confirm
            {
                saved = next.ok();
            }
        });
    if let Some(cfg) = saved {
        commands.push(UiCommand::UpdateSettings(Box::new(cfg)));
    } else if !cancel && !modal.should_close() {
        ui_state.hotkey_dialog = Some(editor);
        return;
    }
    if !state.passive_overlay {
        commands.push(UiCommand::SetEditingHotkeys(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_listed_keys_work_with_the_native_parser() {
        for &key in KEY_OPTIONS {
            assert!(parse_key(key).is_ok(), "{key}");
        }
        assert!(!KEY_OPTIONS.contains(&"F12"));
    }

    #[test]
    fn editor_preserves_pgdn_and_rejects_conflicting_bindings() {
        let cfg = Settings::default();
        let editor = HotkeyEditor::from_binding(0, "PgDn");
        assert_eq!(editor.validate(&cfg).unwrap().keys, cfg.keys);
        let editor = HotkeyEditor::from_binding(2, "Ctrl+Alt+V");
        assert!(editor.validate(&cfg).unwrap_err().contains("оверлей"));
        let editor = HotkeyEditor::from_binding(4, "Ctrl+Shift+K");
        assert_eq!(editor.formatted(), "Ctrl+Shift+K");
        assert!(HotkeyEditor::from_binding(usize::MAX, "Alt+K").validate(&cfg).is_err());
    }

    #[test]
    fn passive_overlay_leaves_game_keys_alone_and_allows_manual_binding() {
        let ctx = Context::default();
        let mut ui = VoidUi::new();
        let state = UiState { overlay: true, passive_overlay: true, ..Default::default() };
        let mut commands = Vec::new();
        ui.hotkey_dialog = Some(HotkeyEditor::from_binding(4, "Ctrl+Alt+V"));
        let key = |key| egui::Event::Key {
            key,
            physical_key: Some(key),
            modifiers: egui::Modifiers::NONE,
            pressed: true,
            repeat: false,
        };
        for events in [vec![], vec![], vec![key(Key::PageDown)], vec![key(Key::Enter)]] {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |_| {
                render_dialog(&mut ui, &ctx, &state, &mut commands);
            })
            .drop_without_applying_deltas();
        }
        let editor = ui.hotkey_dialog.as_mut().unwrap();
        assert!(!editor.listening);
        assert_eq!(editor.formatted(), "Ctrl+Alt+V");
        assert!(commands.is_empty());
        editor.modifiers[0] = false;
        editor.manual();
        assert_eq!(editor.validate(&state.settings).unwrap().keys[4], "Alt+V");
    }

    #[test]
    fn changing_overlay_to_alt_v_clears_ctrl_and_commits_on_enter() {
        let ctx = Context::default();
        let mut ui = VoidUi::new();
        let state = UiState::default();
        let mut commands = Vec::new();
        ui.hotkey_dialog = Some(HotkeyEditor::from_binding(4, "Ctrl+Alt+V"));
        let press = |key, physical_key, modifiers| egui::Event::Key {
            key,
            physical_key: Some(physical_key),
            modifiers,
            pressed: true,
            repeat: false,
        };
        // Use the physical V even when another layout reports a different logical key.
        for events in [
            vec![],
            vec![],
            vec![press(Key::M, Key::V, egui::Modifiers::ALT)],
            vec![press(Key::Enter, Key::Enter, egui::Modifiers::NONE)],
        ] {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |_| {
                render_dialog(&mut ui, &ctx, &state, &mut commands);
            })
            .drop_without_applying_deltas();
        }
        assert!(ui.hotkey_dialog.is_none());
        assert!(
            matches!(commands.as_slice(),[UiCommand::UpdateSettings(cfg),UiCommand::SetEditingHotkeys(false)] if cfg.keys.last().is_some_and(|s|s=="Alt+V"))
        );
    }

    #[test]
    fn modal_captures_page_down_and_escape_restores_global_keys() {
        let ctx = Context::default();
        let mut ui_state = VoidUi::new();
        let state = UiState::default();
        let mut commands = Vec::new();
        ui_state.hotkey_dialog = Some(HotkeyEditor::from_binding(0, "F5"));
        let key_press = |key, modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            modifiers,
            pressed: true,
            repeat: false,
        };
        let ctrl_shift = egui::Modifiers { ctrl: true, shift: true, ..egui::Modifiers::NONE };
        for events in [vec![], vec![], vec![key_press(Key::PageDown, ctrl_shift)]] {
            let input = egui::RawInput { events, ..Default::default() };
            ctx.run_ui(input, |_| render_dialog(&mut ui_state, &ctx, &state, &mut commands))
                .drop_without_applying_deltas();
        }
        assert_eq!(ui_state.hotkey_dialog.as_ref().unwrap().formatted(), "Ctrl+Shift+PgDn");
        assert!(commands.is_empty());
        let input = egui::RawInput {
            events: vec![key_press(Key::Escape, egui::Modifiers::NONE)],
            ..Default::default()
        };
        ctx.run_ui(input, |_| render_dialog(&mut ui_state, &ctx, &state, &mut commands))
            .drop_without_applying_deltas();
        assert!(ui_state.hotkey_dialog.is_none());
        assert!(matches!(commands.as_slice(), [UiCommand::SetEditingHotkeys(false)]));
    }
}
