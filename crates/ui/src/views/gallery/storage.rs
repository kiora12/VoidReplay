//! On-demand storage panel. Row buttons only ask for confirmation, and the
//! actual command includes the precise entry shown in that confirmation.
use super::{
    Action, Align2, Colors, Kind, RED, Rect, Sense, Ui, UiCommand, UiState, card, clipped,
    format_bytes, label, vec2,
};
use crate::locale::tr;
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::SystemTime,
};
use void_core::library::{Entry, Inventory, LibraryAction as Task, Preferences};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Old,
    Duplicates,
    Trash,
}

#[derive(Default, Debug)]
#[expect(clippy::redundant_pub_crate, reason = "only re-exported internally for VoidUi")]
pub(crate) struct StoragePanel {
    pub(super) favorites: bool,
    showing: bool,
    limit: u16,
    filter: Filter,
    confirm: Option<Entry>,
    cached: Weak<Inventory>,
    prefs: Weak<Preferences>,
    rows: Vec<usize>,
}

fn low_space(state: &UiState) -> bool {
    state.free_bytes.is_some_and(|b| b < 2_147_483_648)
}

fn bar(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover()).0
}

fn right(row: Rect, width: f32) -> Rect {
    Rect::from_min_max(row.right_top() - vec2(width, 0.), row.max)
}

fn favorite_button(ui: &Ui, r: Rect, c: Colors, selected: bool) -> bool {
    Action::new("", "favorite")
        .kind(if selected { Kind::Tinted } else { Kind::Ghost })
        .draw(ui, r, c, "only-favorites")
        .on_hover_text(tr(ui, if selected { "Все записи" } else { "Только избранное" }))
        .clicked()
}

impl StoragePanel {
    pub(crate) const fn open(&self) -> bool {
        self.showing
    }

    pub(crate) fn close(&mut self, commands: &mut Vec<UiCommand>) {
        if self.showing {
            commands.push(UiCommand::Library(Task::Close));
            self.showing = false;
            self.confirm = None;
            self.rows = Vec::new();
            self.cached = Weak::new();
        }
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui,
        state: &UiState,
        c: Colors,
        commands: &mut Vec<UiCommand>,
    ) {
        let row = bar(ui, 28.);
        let manage = right(row, 132.);
        let favorites =
            Rect::from_center_size(manage.left_center() - vec2(23., 0.), vec2(34., 28.));
        let path = Rect::from_min_max(row.min, favorites.left_bottom() - vec2(5., 0.));
        crate::design::clipped_raw(ui, path, &state.settings.dir, 12.5, false, c.sub);
        ui.interact(path, ui.make_persistent_id("folder-hint"), Sense::hover())
            .on_hover_text(&state.settings.dir);
        if favorite_button(ui, favorites, c, self.favorites) {
            self.favorites = !self.favorites;
        }
        let low = low_space(state);
        if Action::new("Хранилище", "disk")
            .kind(if low { Kind::Danger } else { Kind::Tinted })
            .draw(ui, manage, c, "storage")
            .on_hover_text(tr(
                ui,
                if low {
                    "Мало места на диске"
                } else {
                    "Размер записей VOID, дубликаты и корзина"
                },
            ))
            .clicked()
        {
            self.showing = true;
            self.limit = state.storage.preferences.limit_gb;
            self.filter = Filter::All;
            commands.push(UiCommand::Library(Task::Analyze));
        }
        if !state.storage.message.is_empty() && !state.storage.working {
            ui.colored_label(RED, tr(ui, &state.storage.message));
        }
    }

    fn summary(
        &mut self,
        ui: &mut Ui,
        state: &UiState,
        list: &Inventory,
        c: Colors,
        out: &mut Vec<UiCommand>,
    ) {
        card(ui, c, |ui| {
            let row = bar(ui, 25.);
            let total = format!("{} · {} файлов VOID", format_bytes(list.bytes), list.files.len());
            let free = state.free_bytes.map_or_else(|| "—".into(), format_bytes);
            let origin = label(
                ui,
                row.right_center(),
                Align2::RIGHT_CENTER,
                &format!("Свободно {free}"),
                13.,
                false,
                if low_space(state) { RED } else { c.sub },
            );
            clipped(
                ui,
                Rect::from_min_max(row.min, origin.left_bottom() - vec2(8., 0.)),
                &total,
                15.,
                true,
                c.fg,
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(tr(ui, "Лимит, ГБ"));
                ui.add(egui::DragValue::new(&mut self.limit).range(0..=16384));
                let changed = self.limit != state.storage.preferences.limit_gb;
                let save = egui::Button::new(tr(ui, "Применить"));
                if ui.add_enabled(changed && !state.storage.working, save).clicked() {
                    out.push(UiCommand::Library(Task::SetLimit(self.limit)));
                }
                let bytes = u64::from(state.storage.preferences.limit_gb) * 1024 * 1024 * 1024;
                if bytes != 0 && list.bytes > bytes {
                    ui.colored_label(
                        RED,
                        tr(ui, format!("Сверх лимита {}", format_bytes(list.bytes - bytes))),
                    );
                } else {
                    ui.weak(tr(ui, "0 отключает лимит"));
                }
            });
            ui.weak(tr(ui, "Лимит служит подсказкой. VOID ничего не удаляет автоматически."));
        });
    }

    fn filters(&mut self, ui: &mut Ui, list: &Inventory) {
        ui.horizontal_wrapped(|ui| {
            for (filter, title) in [
                (Filter::All, "Все"),
                (Filter::Old, "Старше 30 дней"),
                (Filter::Duplicates, "Дубликаты"),
                (Filter::Trash, "Корзина"),
            ] {
                if ui.selectable_value(&mut self.filter, filter, tr(ui, title)).changed() {
                    self.cached = Weak::new();
                    self.confirm = None;
                }
            }
        });
        if self.filter == Filter::Trash {
            ui.weak(tr(ui,format!(
                "В корзине VOID {}. Она хранится на этом диске. Чтобы освободить место, удалите ненужные файлы в Проводнике.",
                format_bytes(list.trash_bytes)
            )));
        }
    }

    fn refresh(&mut self, list: &Arc<Inventory>, prefs: &Arc<Preferences>) {
        if self.cached.ptr_eq(&Arc::downgrade(list)) && self.prefs.ptr_eq(&Arc::downgrade(prefs)) {
            return;
        }
        self.cached = Arc::downgrade(list);
        self.prefs = Arc::downgrade(prefs);
        self.rows.clear();
        self.confirm = None;
        let now = SystemTime::now();
        let files = if self.filter == Filter::Trash { &list.trash } else { &list.files };
        for (index, entry) in files.iter().enumerate() {
            let eligible = match self.filter {
                Filter::All | Filter::Trash => true,
                Filter::Old => {
                    now.duration_since(entry.modified).is_ok_and(|age| age.as_secs() >= 30 * 86_400)
                }
                Filter::Duplicates => entry.duplicate_of.is_some(),
            };
            if eligible
                && (matches!(self.filter, Filter::All | Filter::Trash)
                    || !prefs.favorite(&list.root.join(&entry.relative)))
            {
                self.rows.push(index);
            }
        }
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui,
        state: &UiState,
        c: Colors,
        out: &mut Vec<UiCommand>,
    ) {
        let storage = &state.storage;
        ui.spacing_mut().item_spacing.y = 8.;
        let header = bar(ui, 34.);
        let back = right(header, 132.);
        label(ui, header.left_center(), Align2::LEFT_CENTER, "Хранилище", 18., true, c.fg);
        if Action::new("К клипам", "close").draw(ui, back, c, "close-storage").clicked() {
            self.close(out);
            return;
        }
        if !storage.message.is_empty() {
            ui.colored_label(c.accent, tr(ui, &storage.message));
        }
        if storage.working {
            ui.weak(tr(ui, "Вернитесь к клипам, чтобы остановить проверку."));
            return;
        }
        let Some(list) =
            storage.inventory.as_ref().filter(|v| v.root == Path::new(&state.settings.dir))
        else {
            let retry = bar(ui, 36.);
            if Action::new("Обновить список", "refresh")
                .draw(ui, retry, c, "retry-inventory")
                .clicked()
            {
                out.push(UiCommand::Library(Task::Analyze));
            }
            return;
        };
        self.summary(ui, state, list, c, out);
        self.filters(ui, list);
        if self.filter == Filter::Duplicates && !list.verified {
            ui.weak(tr(
                ui,
                "Проверка сравнит записи одинакового размера по байтам. Избранное будет защищено.",
            ));
            let check = bar(ui, 36.);
            if Action::new("Найти точные копии", "refresh")
                .kind(Kind::Tinted)
                .draw(ui, check, c, "check-dupes")
                .clicked()
            {
                out.push(UiCommand::Library(Task::Duplicates));
            }
            return;
        }
        self.refresh(list, &storage.preferences);
        if self.rows.is_empty() {
            ui.weak(tr(
                ui,
                match self.filter {
                    Filter::All => {
                        "Записей VOID со встроенными метками нет. Сторонние файлы защищены."
                    }
                    Filter::Old => "Нет записей старше 30 дней вне избранного.",
                    Filter::Duplicates => "Лишних точных копий нет.",
                    Filter::Trash => "Корзина VOID пуста.",
                },
            ));
            return;
        }
        let restoring = self.filter == Filter::Trash;
        if restoring {
            let open = bar(ui, 32.);
            if Action::new("Открыть корзину в Проводнике", "folder")
                .draw(ui, open, c, "explore-trash")
                .clicked()
            {
                out.push(UiCommand::Library(Task::OpenTrash));
            }
        }
        let files = if restoring { &list.trash } else { &list.files };
        let count = self.rows.len();
        // The parent scrolls the whole page. Paint only the visible subset.
        ui.spacing_mut().item_spacing.y = 0.;
        let top = ui.next_widget_position().y;
        let area = ui.clip_rect();
        let offset = |i| row_top(i) + top;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let start = (((area.top() - top) / 68.).floor() as usize).min(count);
        ui.add_space(row_top(start));
        let mut shown = start;
        for slot in start..count {
            if offset(slot) >= area.bottom() {
                break;
            }
            let Some(entry) = self.rows.get(slot).and_then(|i| files.get(*i)) else { break };
            self.row(ui, state, entry, c, out);
            shown += 1;
        }
        ui.add_space(row_top(count - shown));
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        state: &UiState,
        entry: &Entry,
        c: Colors,
        out: &mut Vec<UiCommand>,
    ) {
        let restoring = self.filter == Filter::Trash;
        let path = Path::new(&state.settings.dir).join(&entry.relative);
        let protected = !restoring && state.storage.preferences.favorite(&path);
        let row = bar(ui, 68.).shrink2(vec2(0., 4.));
        super::shell(ui, row, c);
        let confirming = self.confirm.as_ref() == Some(entry);
        let cancel = right(row.shrink(12.), 122.);
        // A double-click at the original position must never confirm a move.
        let main = if confirming { cancel.translate(vec2(-128., 0.)) } else { cancel };
        let text_width = main.left() - row.left() - 25.;
        let title = Rect::from_min_size(row.min + vec2(13., 8.), vec2(text_width, 22.));
        let detail = title.translate(vec2(0., 21.));
        let name = entry.relative.to_string_lossy();
        let date =
            chrono::DateTime::<chrono::Local>::from(entry.modified).format("%d.%m.%Y").to_string();
        let detail_text = entry.duplicate_of.as_ref().map_or_else(
            || format!("{date} · {}", tr(ui, format_bytes(entry.bytes))),
            |other| {
                format!(
                    "{} · {} {}",
                    tr(ui, format_bytes(entry.bytes)),
                    tr(ui, "Копия"),
                    other.display()
                )
            },
        );
        crate::design::clipped_raw(ui, title, &name, 13., true, c.fg);
        crate::design::clipped_raw(ui, detail, &detail_text, 12., false, c.sub);
        ui.interact(
            title.union(detail),
            ui.make_persistent_id(("shelf", &entry.relative)),
            Sense::hover(),
        )
        .on_hover_text(format!("{name}\n{detail_text}"));
        let (caption, style) = if protected {
            ("Избранное", Kind::Disabled)
        } else if restoring {
            ("Вернуть", Kind::Tinted)
        } else if confirming {
            ("Подтвердить", Kind::Danger)
        } else {
            ("В корзину", Kind::Normal)
        };
        if confirming
            && Action::new("Отмена", "")
                .kind(Kind::Ghost)
                .draw(ui, cancel, c, ("cancel-trash", &entry.relative))
                .clicked()
        {
            self.confirm = None;
        }
        if Action::new(caption, "")
            .kind(style)
            .draw(ui, main, c, ("manage", &entry.relative, caption))
            .on_hover_text(name.as_ref())
            .clicked()
            && !protected
        {
            if restoring {
                out.push(UiCommand::Library(Task::Restore(entry.clone())));
            } else if confirming {
                self.confirm = None;
                out.push(UiCommand::Library(Task::ToTrash(entry.clone())));
            } else {
                self.confirm = Some(entry.clone());
            }
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn row_top(index: usize) -> f32 {
    index as f32 * 68.
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput, pos2};

    fn entry() -> Entry {
        Entry {
            relative: "Игра/VOID_recording.mp4".into(),
            modified: SystemTime::UNIX_EPOCH,
            bytes: 42,
            duplicate_of: None,
        }
    }

    #[test]
    fn favorites_do_not_appear_in_cleanup_suggestions() {
        let report = Arc::new(Inventory { files: vec![entry()], ..Inventory::default() });
        let mut prefs = Arc::new(Preferences::default());
        let mut panel = StoragePanel { filter: Filter::Old, ..StoragePanel::default() };
        panel.refresh(&report, &prefs);
        assert_eq!(panel.rows, vec![0]);
        Arc::make_mut(&mut prefs).set_favorite(&entry().relative, true);
        panel.refresh(&report, &prefs);
        assert_eq!(panel.rows, Vec::<usize>::new());
    }

    #[test]
    fn trash_action_requires_a_second_click_and_protects_favorites() {
        let ctx = Context::default();
        let mut panel = StoragePanel::default();
        let mut state = UiState::default();
        let palette = crate::theme::colors("glass", "violet");
        let mut interact = |state: &UiState, x: f32| {
            let point = pos2(x, 34.);
            let click = |pressed| Event::PointerButton {
                pos: point,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            let mut out = Vec::new();
            for events in
                [vec![], vec![Event::PointerMoved(point)], vec![click(true)], vec![click(false)]]
            {
                let raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(560., 90.))),
                    events,
                    ..RawInput::default()
                };
                ctx.run_ui(raw, |ui| {
                    panel.row(ui, state, &entry(), palette, &mut out);
                })
                .drop_without_applying_deltas();
            }
            out
        };
        assert!(interact(&state, 495.).is_empty());
        assert!(interact(&state, 495.).is_empty());
        assert!(interact(&state, 495.).is_empty());
        assert!(matches!(
            interact(&state, 367.).as_slice(),
            [UiCommand::Library(Task::ToTrash(_))]
        ));
        let path = Path::new(&state.settings.dir).join(entry().relative);
        Arc::make_mut(&mut state.storage.preferences).set_favorite(&path, true);
        assert!(interact(&state, 495.).is_empty());
        assert!(interact(&state, 367.).is_empty());
    }
}
