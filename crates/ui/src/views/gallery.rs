//! Local clip library. Only the opened clip asks the host to start a player.
use crate::design::clipped_raw;
use crate::locale::{language, tr};
use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use void_core::locale::Language;

use chrono::{DateTime, Datelike};
use egui::{
    Align2, Color32, Context, Frame, Id, Modal, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use void_core::ClipInfo;
use void_core::export::{Edit, Soundtrack};
use void_core::library::{LibraryAction, Preferences};
mod export;
mod inspect;
mod storage;
pub(crate) use storage::StoragePanel;

use crate::{
    Playback, PlayerCommand, Tab, UiCommand, UiState, VoidUi,
    design::{Action, Kind, card, clipped, fraction, glass, hit, label, shell},
    format_bytes, format_duration_mmss,
    icons::icon,
    theme::{Colors, RED, colors},
};

#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "drag, looping, trim and presentation are independent player states"
)]
pub(crate) struct ClipPlayer {
    clip: ClipInfo,
    position: f64,
    trim_open: bool,
    show_check: bool,
    trim_start: f64,
    trim_end: f64,
    at_frames: [bool; 2],
    share: Option<Edit>,
    dragging: bool,
    pending_seek: Option<Instant>,
    restart_sent: bool,
    fullscreen: bool,
    click_deadline: Option<f64>,
    last_input: Option<f64>,
}

impl ClipPlayer {
    fn open(clip: &ClipInfo) -> Self {
        let trim_end = clip.duration.max(0.);
        Self {
            clip: clip.clone(),
            position: 0.,
            trim_open: false,
            show_check: false,
            trim_start: 0.,
            trim_end,
            at_frames: [false; 2],
            share: None,
            dragging: false,
            pending_seek: None,
            restart_sent: false,
            fullscreen: false,
            click_deadline: None,
            last_input: None,
        }
    }

    fn seek_time(&self) -> f64 {
        // A seek to the container duration has no following video frame.
        self.position.min((self.clip.duration - 0.05).max(0.))
    }

    fn update(&mut self, playback: &Playback) {
        if !playback.ended {
            self.restart_sent = false;
        }
        if playback.duration.is_finite() && playback.duration > 0. {
            if !self.at_frames[1] && (self.trim_end - self.clip.duration).abs() < f64::EPSILON {
                self.trim_end = playback.duration;
            }
            self.clip.duration = playback.duration;
        }
        // Keep the thumb under the pointer during a drag and while the worker is seeking.
        if self.dragging
            || self.pending_seek.is_some_and(|start| {
                start.elapsed() < Duration::from_millis(350)
                    && (self.position - playback.position).abs() > 0.2
            })
        {
            return;
        }
        self.pending_seek = None;
        self.position = if playback.ended {
            self.clip.duration
        } else {
            playback.position.max(0.).min(self.clip.duration)
        };
    }

    fn valid_range(&self) -> bool {
        0. <= self.trim_start
            && self.trim_start < self.trim_end
            && self.trim_end <= self.clip.duration
    }
}

impl VoidUi {
    /// Used by the isolated native player check. Does not save or alter a clip.
    #[doc(hidden)]
    pub fn preview_clip_tools(&mut self, editing: bool) -> bool {
        let Some(player) = self.player_dialog.as_mut() else {
            return false;
        };
        player.trim_open = editing;
        player.show_check = !editing;
        player.share = editing.then_some(Edit {
            limit_mb: None,
            audio: Soundtrack::Mix([100, 25, 0, 0]),
            portrait: Some(64),
            at_frames: [false; 2],
        });
        true
    }

    #[must_use]
    pub fn player_fullscreen(&self) -> bool {
        self.player_dialog.as_ref().is_some_and(|p| p.fullscreen)
    }

    pub fn set_player_fullscreen(&mut self, ctx: &Context, overlay: bool, enabled: bool) {
        let Some(player) = &mut self.player_dialog else { return };
        if player.fullscreen == enabled {
            return;
        }
        player.fullscreen = enabled;
        player.click_deadline = None;
        player.last_input = None;
        player.dragging = false;
        // The overlay HWND already spans its monitor. Never expand the hidden root.
        if !overlay {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(enabled));
        }
        ctx.request_repaint();
    }
}

pub(crate) fn open_clip(ui_state: &mut VoidUi, clip: &ClipInfo, commands: &mut Vec<UiCommand>) {
    let player = ClipPlayer::open(clip);
    commands.push(UiCommand::Player(PlayerCommand::Open { path: clip.path.clone(), at_secs: 0. }));
    ui_state.player_dialog = Some(player);
}

fn readable_date(value: &str, lang: Language) -> (String, String) {
    const MONTHS: [&str; 12] = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let Ok(date) = DateTime::parse_from_rfc3339(value) else {
        return (lang.text("Без даты").into_owned(), String::new());
    };
    let month = MONTHS.get(date.month0() as usize).copied().unwrap_or_default();
    let month = lang.text(month);
    let date_label = match lang {
        Language::Russian => format!("{} {month} {} г.", date.day(), date.year()),
        Language::English => format!("{month} {}, {}", date.day(), date.year()),
        Language::Chinese => format!("{}年{}月{}日", date.year(), date.month(), date.day()),
        Language::Persian => format!("{} {month} {}", date.day(), date.year()),
    };
    (date_label, date.format("%H:%M").to_string())
}

fn category(clip: &ClipInfo) -> &'static str {
    if clip.name.contains("_Session_") {
        "Запись"
    } else if clip.name.contains("_Clip_") {
        "Клип"
    } else if clip.name.contains("_Copy_") {
        "Копия"
    } else if clip.name.contains("_Export_") || clip.name.contains("_Discord_") {
        "Экспорт"
    } else if clip.name.contains("_Recovered_") {
        "Восстановлено"
    } else {
        "Видео"
    }
}

fn file_stem(clip: &ClipInfo) -> &str {
    std::path::Path::new(&clip.name)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(&clip.name)
}

fn container_name(clip: &ClipInfo) -> String {
    std::path::Path::new(&clip.name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|ext| {
            !ext.is_empty() && ext.len() <= 5 && ext.bytes().all(|v| v.is_ascii_alphanumeric())
        })
        .map_or_else(|| "—".into(), str::to_ascii_uppercase)
}

pub(super) fn duration_or_format(clip: &ClipInfo) -> String {
    if clip.duration.is_finite() && clip.duration > 0. {
        format_duration_mmss(clip.duration)
    } else {
        container_name(clip)
    }
}

fn game_name(clip: &ClipInfo) -> &str {
    let game = clip.game.trim();
    if game.is_empty() || game == "VOID" {
        return if clip.name.starts_with("VOID_") { category(clip) } else { file_stem(clip) };
    }
    let short = game
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        .and_then(|(name, _)| name.rsplit(['/', '\\']).next())
        .unwrap_or(game);
    if short.eq_ignore_ascii_case("deadlock") { "Deadlock" } else { short }
}

pub(super) fn clip_title(clip: &ClipInfo, lang: Language) -> String {
    let game = game_name(clip);
    if clip.game.trim().is_empty() || clip.game.trim() == "VOID" {
        if clip.name.starts_with("VOID_") { lang.text(game).into_owned() } else { game.into() }
    } else if category(clip) == "Видео" {
        // NVIDIA titles frequently already begin with the game and a timestamp.
        let stem = file_stem(clip);
        if stem.get(..game.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(game)) {
            stem.into()
        } else {
            format!("{game} · {stem}")
        }
    } else {
        let game = if game == "Рабочий стол" {
            lang.text(game)
        } else {
            std::borrow::Cow::Borrowed(game)
        };
        format!("{game} · {}", lang.text(category(clip)))
    }
}

pub(super) fn compact_date(clip: &ClipInfo) -> String {
    DateTime::parse_from_rfc3339(&clip.date)
        .map_or_else(|_| "Без даты".into(), |date| date.format("%d.%m.%Y  ·  %H:%M").to_string())
}

/// Shared by the library and widget. A missing image never blocks the UI.
pub(super) fn thumbnail(
    ui: &Ui,
    r: Rect,
    texture: Option<egui::TextureId>,
    c: Colors,
    active: bool,
) {
    if let Some(texture) = texture {
        egui::Image::new((texture, r.size())).corner_radius(9).paint_at(ui, r);
    } else {
        glass(ui, r, c.accent.gamma_multiply(0.18), c.accent.gamma_multiply(0.04), 9);
    }
    ui.painter().rect_stroke(
        r,
        9,
        Stroke::new(1., if active { c.accent } else { c.line }),
        StrokeKind::Inside,
    );
    if active || texture.is_none() {
        let radius = r.height() * 0.27;
        ui.painter().circle_filled(r.center(), radius, Color32::from_black_alpha(148));
        icon(ui.painter(), r.center(), "play", radius * 1.25, Color32::WHITE);
    }
}

fn controls(
    ui: &mut Ui,
    ui_state: &mut VoidUi,
    state: &UiState,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
    let pick = Rect::from_center_size(bar.right_center() - vec2(71., 0.), vec2(142., 38.));
    let folder = Rect::from_center_size(pick.left_center() - vec2(28., 0.), vec2(38., 38.));
    let refresh = Rect::from_center_size(folder.left_center() - vec2(28., 0.), vec2(38., 38.));
    let search = Rect::from_min_max(bar.min, refresh.left_bottom() - vec2(9., 0.));
    let fill = if state.settings.theme == "glass" { c.field.gamma_multiply(0.46) } else { c.field };
    // With a custom frame egui ignores TextEdit::margin. Include the 1 pt stroke
    // in the 12 pt inset so the placeholder, caret and query start together.
    let frame = Frame::new()
        .inner_margin(egui::Margin::symmetric(11, 5))
        .corner_radius(11)
        .stroke(Stroke::new(1., c.line))
        .fill(fill);
    let response = crate::locale::search_edit(ui, search, &mut ui_state.search, |ui, query| {
        ui.place(
            search,
            egui::TextEdit::singleline(query)
                .id_salt("gallery-search")
                .frame(frame)
                .hint_text(tr(ui, "Игра, дата или имя файла"))
                .desired_width(f32::INFINITY)
                .align(Align2::LEFT_CENTER),
        )
    });
    if response.has_focus() {
        ui.painter().rect_stroke(search, 11, Stroke::new(1., c.accent), StrokeKind::Inside);
    }
    if Action::new("", "refresh")
        .draw(ui, refresh, c, "refresh-library")
        .on_hover_text(tr(ui, "Обновить галерею"))
        .clicked()
    {
        commands.push(UiCommand::Refresh);
    }
    if Action::new("", "external")
        .draw(ui, folder, c, "open-library")
        .on_hover_text(tr(ui, "Открыть папку в проводнике"))
        .clicked()
    {
        commands.push(UiCommand::OpenFolder);
    }
    let note = "Новая папка будет использоваться со следующего сеанса.";
    if Action::new("Сменить папку", "folder")
        .kind(Kind::Tinted)
        .draw(ui, pick, c, "pick-library")
        .on_hover_text(tr(
            ui,
            if state.status.active {
                note
            } else {
                "Выбрать папку для клипов и записей"
            },
        ))
        .clicked()
    {
        commands.push(UiCommand::PickFolder);
    }
    ui.add_space(6.);
    ui_state.storage_panel.controls(ui, state, c, commands);
    if state.status.active {
        ui.label(egui::RichText::new(tr(ui, note)).size(12.5).color(c.sub));
    }
    if state.partials_count > 0 && !state.status.active {
        ui.add_space(13.);
        card(ui, c, |ui| {
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
            let recover =
                Rect::from_center_size(row.right_center() - vec2(66., 0.), vec2(132., 38.));
            let count = format!("Незавершённых записей — {}", state.partials_count);
            clipped(
                ui,
                Rect::from_min_max(row.min, recover.left_bottom() - vec2(8., 0.)),
                &count,
                14.,
                true,
                c.fg,
            );
            let (name, kind) = if state.exporting {
                ("Восстановление…", Kind::Disabled)
            } else {
                ("Восстановить", Kind::Normal)
            };
            if Action::new(name, "").kind(kind).draw(ui, recover, c, "recover-clips").clicked() {
                commands.push(UiCommand::RecoverPartials);
            }
        });
    }
}

fn empty(
    ui: &mut Ui,
    ui_state: &mut VoidUi,
    c: Colors,
    search: bool,
    overlay: bool,
    commands: &mut Vec<UiCommand>,
) {
    ui.add_space(65.);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 198.), Sense::hover());
    let top = r.center_top();
    let badge = Rect::from_center_size(top + vec2(0., 33.), vec2(66., 66.));
    ui.painter().rect_filled(badge, c.radius, c.accent.gamma_multiply(0.14));
    icon(ui.painter(), badge.center(), "gallery", 32., c.accent);
    let (title, subtitle, button) = if search {
        ("Ничего не найдено", "Измените поисковый запрос.", "Очистить поиск")
    } else {
        ("Записей пока нет", "Здесь появятся сохранённые клипы и видео.", "Перейти к захвату")
    };
    label(ui, top + vec2(0., 93.), Align2::CENTER_CENTER, title, 17., true, c.fg);
    label(ui, top + vec2(0., 124.), Align2::CENTER_CENTER, subtitle, 14., false, c.sub);
    let rect = Rect::from_center_size(top + vec2(0., 172.), vec2(162., 38.));
    if Action::new(button, "").draw(ui, rect, c, "empty-library").clicked() {
        if search {
            ui_state.search.clear();
        } else {
            ui_state.tab = Tab::Home;
            if overlay {
                commands.push(UiCommand::SetOverlay(false));
            }
        }
    }
}

#[derive(Debug)]
struct Hover {
    path: std::path::PathBuf,
    since: f64,
    next: f64,
    area: Rect,
}

fn scrub(
    ui: &Ui,
    state: &UiState,
    clip: &ClipInfo,
    hover: &mut Option<Hover>,
    thumb: Rect,
    response: &egui::Response,
    out: &mut Vec<UiCommand>,
) -> Option<(egui::TextureId, u8)> {
    if state.settings.potato
        || clip.duration <= 0.
        || !clip.duration.is_finite()
        || !response.hovered()
        || response.clicked()
    {
        return None;
    }
    let pointer = response.hover_pos().filter(|pos| thumb.contains(*pos))?;
    let now = ui.input(|i| i.time);
    if hover.as_ref().is_none_or(|h| h.path != clip.path || h.area != thumb) {
        *hover = Some(Hover { path: clip.path.clone(), since: now, next: now, area: thumb });
    }
    let h = hover.as_mut()?;
    if now - h.since < 0.25 {
        ui.ctx().request_repaint_after(Duration::from_millis(255));
        return None;
    }
    let fraction = (pointer.x - thumb.left()) / thumb.width();
    let slot = (0_u8..16).find(|s| fraction < f32::from(*s + 1) / 16.).unwrap_or(15);
    let cached = state.hover_preview.as_ref().filter(|(p, _, _)| p == &clip.path);
    if cached.is_none_or(|(_, s, _)| *s != slot) {
        if now >= h.next {
            out.push(UiCommand::Scrub(clip.path.clone(), slot));
            h.next = now + 0.25;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(260));
    }
    cached.and_then(|(_, s, texture)| texture.map(|id| (id, *s)))
}

fn clip_menu(
    response: &egui::Response,
    ui_state: &mut VoidUi,
    state: &UiState,
    clip: &ClipInfo,
    commands: &mut Vec<UiCommand>,
) -> (bool, &'static str) {
    let favorite = state.storage.preferences.favorite(&clip.path);
    let title =
        if favorite { "Убрать из избранного" } else { "В избранное" };
    response.context_menu(|ui| {
        if ui.button(tr(ui, "Смотреть")).clicked() {
            open_clip(ui_state, clip, commands);
            ui.close();
        }
        if ui.add_enabled(!state.storage.working, egui::Button::new(tr(ui, title))).clicked() {
            commands
                .push(UiCommand::Library(LibraryAction::SetFavorite(clip.path.clone(), !favorite)));
            ui.close();
        }
        if ui.button(tr(ui, "Показать в папке")).clicked() {
            commands.push(UiCommand::ShowInFolder(clip.path.clone()));
            ui.close();
        }
    });
    (favorite, title)
}

fn clip_row(
    ui: &mut Ui,
    ui_state: &mut VoidUi,
    state: &UiState,
    clip: &ClipInfo,
    time: &str,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 80.), Sense::hover());
    let texture = state.thumbnails.get(&clip.path).copied();
    if texture.is_none()
        && ui_state.player_dialog.is_none()
        && ui.is_rect_visible(r.expand2(vec2(0., 180.)))
    {
        commands.push(UiCommand::Thumbnail(clip.path.clone()));
    }
    if !ui.is_rect_visible(r) {
        return;
    }
    let response =
        hit(ui, Rect::from_min_max(r.min, r.max - vec2(44., 0.)), ("clip", &clip.path), true);
    let (favorite, favorite_label) = clip_menu(&response, ui_state, state, clip, commands);
    shell(ui, r, c);
    if response.hovered() || response.has_focus() {
        ui.painter().rect(
            r,
            c.radius,
            c.accent.gamma_multiply(0.05),
            Stroke::new(1., c.accent.gamma_multiply(0.55)),
            StrokeKind::Inside,
        );
    }
    let thumb = Rect::from_center_size(r.left_center() + vec2(64., 0.), vec2(96., 54.));
    let preview = if texture.is_some() && ui_state.player_dialog.is_none() {
        scrub(ui, state, clip, &mut ui_state.gallery_index.hover, thumb, &response, commands)
    } else {
        None
    };
    if let Some((id, slot)) = preview {
        thumbnail(ui, thumb, Some(id), c, false);
        let fraction = (f32::from(slot) + 0.5) / 16.;
        let marker = thumb.shrink(5.);
        ui.painter().line_segment(
            [marker.left_bottom(), marker.left_bottom() + vec2(marker.width() * fraction, 0.)],
            Stroke::new(2., c.accent),
        );
        response.clone().on_hover_ui(|ui| {
            ui.image((id, vec2(224., 126.)));
            ui.label(format_duration_mmss(f64::from(fraction) * clip.duration));
        });
    } else {
        thumbnail(ui, thumb, texture, c, response.hovered() || response.has_focus());
        response.clone().on_hover_text(&clip.name);
    }
    let title = clip_title(clip, language(ui.ctx()));
    let mut details = format_bytes(clip.size);
    if !time.is_empty() {
        details = format!("{time} · {details}");
    }
    if !clip.marks.is_empty() {
        details.push_str(" · Меток ");
        details.push_str(&clip.marks.len().to_string());
    }
    let w = (r.width() - 232.).max(0.);
    clipped_raw(
        ui,
        Rect::from_min_size(r.min + vec2(126., 18.), vec2(w, 22.)),
        &title,
        14.,
        true,
        c.fg,
    );
    clipped(
        ui,
        Rect::from_min_size(r.min + vec2(126., 42.), vec2(w, 19.)),
        &details,
        13.,
        false,
        c.sub,
    );
    let duration = duration_or_format(clip);
    label(ui, r.right_center() - vec2(48., 0.), Align2::RIGHT_CENTER, &duration, 14., true, c.sub);
    let star = Rect::from_center_size(r.right_center() - vec2(23., 0.), vec2(34., 34.));
    if Action::new("", "favorite")
        .kind(if favorite { Kind::Tinted } else { Kind::Ghost })
        .draw(ui, star, c, ("favorite", &clip.path))
        .on_hover_text(tr(ui, favorite_label))
        .clicked()
        && !state.storage.working
    {
        commands.push(UiCommand::Library(LibraryAction::SetFavorite(clip.path.clone(), !favorite)));
    }
    if response.clicked() {
        open_clip(ui_state, clip, commands);
    }
}

#[derive(Debug, Default)]
pub(crate) struct GalleryIndex {
    lang: Language,
    source: Weak<Vec<ClipInfo>>,
    hover: Option<Hover>,
    favorites: Option<Weak<Preferences>>,
    query: String,
    rows: Vec<GalleryRow>,
    height: f32,
}

#[derive(Debug, Clone, Copy)]
struct GalleryRow {
    index: usize,
    top: f32,
    bottom: f32,
    new_day: bool,
}

impl GalleryIndex {
    fn refresh(
        &mut self,
        clips: &Arc<Vec<ClipInfo>>,
        search: &str,
        lang: Language,
        favorites: Option<&Arc<Preferences>>,
    ) {
        let same_filter = match (&self.favorites, favorites) {
            (Some(old), Some(active)) => old.ptr_eq(&Arc::downgrade(active)),
            (None, None) => true,
            _ => false,
        };
        if self.lang == lang
            && self.query == search
            && self.source.ptr_eq(&Arc::downgrade(clips))
            && same_filter
        {
            return;
        }
        self.lang = lang;
        self.favorites = favorites.map(Arc::downgrade);
        self.source = Arc::downgrade(clips);
        search.clone_into(&mut self.query);
        self.rows.clear();
        self.height = 0.;
        let query = search.trim().to_lowercase();
        let mut previous_day = None;
        for (index, clip) in clips.iter().enumerate() {
            if favorites.is_some_and(|prefs| !prefs.favorite(&clip.path)) {
                continue;
            }
            if !query.is_empty() {
                let (day, time) = readable_date(&clip.date, lang);
                if ![
                    clip.name.as_str(),
                    &clip.game,
                    &clip.date,
                    &day,
                    &time,
                    &clip_title(clip, lang),
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
                {
                    continue;
                }
            }
            let day = clip.date.get(..10).unwrap_or_default();
            let new_day = previous_day != Some(day);
            previous_day = Some(day);
            let top = self.height;
            self.height += if new_day { 132. } else { 90. };
            self.rows.push(GalleryRow { index, top, bottom: self.height, new_day });
        }
    }
}

pub fn render(ui_state: &mut VoidUi, ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let c = colors(&state.settings.theme, &state.settings.accent);
    if ui_state.gallery_index.hover.as_ref().is_some_and(|h| {
        !ui.rect_contains_pointer(h.area) || state.settings.potato || ui_state.storage_panel.open()
    }) {
        ui_state.gallery_index.hover = None;
    }
    if ui_state.storage_panel.open() {
        ui_state.storage_panel.render(ui, state, c, commands);
        return;
    }
    ui.spacing_mut().item_spacing.y = 0.;
    controls(ui, ui_state, state, c, commands);
    // The parent owns scrolling. Jump straight to visible rows, plus two for preloading.
    let favorites = ui_state.storage_panel.favorites.then_some(&state.storage.preferences);
    ui_state.gallery_index.refresh(&state.clips, &ui_state.search, language(ui.ctx()), favorites);
    let viewport = ui.clip_rect().expand(180.).translate(-ui.next_widget_position().to_vec2());
    let rows = &ui_state.gallery_index.rows;
    let first = rows.partition_point(|row| row.bottom < viewport.top());
    let last = rows.partition_point(|row| row.top <= viewport.bottom());
    let mut consumed = 0.;
    for slot in first..last {
        let Some(&GalleryRow { index, top, bottom, new_day }) =
            ui_state.gallery_index.rows.get(slot)
        else {
            break;
        };
        let Some(clip) = state.clips.get(index) else { continue };
        if top > consumed {
            ui.add_space(top - consumed);
        }
        consumed = bottom;
        let (day, time) = readable_date(&clip.date, language(ui.ctx()));
        if new_day {
            ui.add_space(21.);
            let (heading, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 21.), Sense::hover());
            label(ui, heading.left_center(), Align2::LEFT_CENTER, &day, 15., true, c.sub);
        }
        ui.add_space(10.);
        clip_row(ui, ui_state, state, clip, &time, c, commands);
    }
    if ui_state.gallery_index.height > consumed {
        ui.add_space(ui_state.gallery_index.height - consumed);
    }
    if ui_state.gallery_index.rows.is_empty() {
        let filtering = !ui_state.search.trim().is_empty();
        if favorites.is_some() && !filtering {
            ui.add_space(28.);
            ui.weak(tr(ui, "В избранном пока пусто. Нажмите на звезду рядом с записью."));
        } else {
            empty(ui, ui_state, c, filtering, state.overlay, commands);
        }
    }
    ui.add_space(12.);
}

/// Only a texture identifier crosses the UI boundary. Playback never decodes on this thread.
fn video(
    ui: &Ui,
    playback: Option<&Playback>,
    screen: Rect,
    c: Colors,
    fullscreen: bool,
    focus: Option<&mut u8>,
) -> Option<egui::Response> {
    let radius = if fullscreen { 0 } else { 14 };
    ui.painter().rect_filled(screen, radius, Color32::BLACK);
    if let Some(error) = playback.and_then(|p| p.error.as_deref()) {
        label(
            ui,
            screen.center() - vec2(0., 15.),
            Align2::CENTER_CENTER,
            "Не удалось воспроизвести видео",
            16.,
            true,
            c.fg,
        );
        let text = screen.shrink(18.).translate(vec2(0., 15.));
        clipped(ui, text, error, 13., false, c.sub);
        return None;
    }
    let Some((p, texture)) = playback.and_then(|p| p.texture.map(|id| (p, id))) else {
        label(ui, screen.center(), Align2::CENTER_CENTER, "Открываем видео…", 14., false, c.sub);
        return None;
    };
    let [width, height] = p.size;
    let extent = |value: u32| f32::from(u16::try_from(value.max(1)).unwrap_or(u16::MAX));
    let size = vec2(extent(width), extent(height));
    let scale = (screen.width() / size.x).min(screen.height() / size.y);
    let frame = Rect::from_center_size(screen.center(), scale * size);
    egui::Image::new((texture, frame.size())).corner_radius(radius).paint_at(ui, frame);
    if let Some(position) = focus {
        export::crop_overlay(ui, frame, position, c);
        return None;
    }
    let response = hit(ui, screen, "toggle-video", true);
    // End snapshots are transient during automatic looping.
    if p.paused && !p.ended {
        ui.painter().circle_filled(screen.center(), 31., Color32::from_black_alpha(155));
        ui.painter().circle_stroke(
            screen.center(),
            31.,
            Stroke::new(1., Color32::from_white_alpha(86)),
        );
        icon(ui.painter(), screen.center(), "play", 28., Color32::WHITE);
    }
    if !fullscreen {
        ui.painter().rect_stroke(screen, radius, Stroke::new(1., c.line), StrokeKind::Inside);
    }
    Some(response)
}

fn fullscreen_key(ctx: &Context, fullscreen: bool) -> bool {
    !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|input| {
            let pressed = input.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::F,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                        ..
                    }
                )
            });
            (pressed && input.consume_key(egui::Modifiers::NONE, egui::Key::F))
                || (fullscreen && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        })
}

// Delay only clicks on the picture. A double click changes the presentation
// without interrupting playback or toggling the worker twice.
fn video_input(
    ctx: &Context,
    response: Option<&egui::Response>,
    player: &mut ClipPlayer,
    resize: &mut bool,
) -> bool {
    let now = ctx.input(|i| i.time);
    if player.click_deadline.is_some() && response.is_some_and(egui::Response::double_clicked) {
        *resize = true;
    }
    if *resize {
        player.click_deadline = None;
        return false;
    }
    if (!player.trim_open || player.fullscreen)
        && !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space))
    {
        player.click_deadline = None;
        return true;
    }
    if response.is_some_and(egui::Response::clicked) {
        let delay = ctx.options(|opt| opt.input_options.max_double_click_delay);
        player.click_deadline = Some(now + delay);
    }
    if let Some(deadline) = player.click_deadline {
        if now >= deadline {
            player.click_deadline = None;
            return true;
        }
        ctx.request_repaint_after(Duration::from_secs_f64(deadline - now));
    }
    false
}

fn timeline(ui: &mut Ui, player: &mut ClipPlayer, c: Colors, commands: &mut Vec<UiCommand>) {
    let duration = player.clip.duration;
    if duration <= 0. {
        return;
    }
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.), Sense::hover());
    let rail = row.shrink2(vec2(8., 0.));
    let seek = ui
        .interact(row, ui.make_persistent_id("clip-scrub"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if (seek.clicked() || seek.dragged() || seek.drag_stopped())
        && let Some(at) = seek.interact_pointer_pos()
    {
        let ratio = ((at.x - rail.left()) / rail.width()).clamp(0., 1.);
        player.position = f64::from(ratio) * duration;
    }
    player.dragging = seek.dragged();
    let mut request = seek.clicked() || seek.drag_stopped();
    if (!player.trim_open || player.fullscreen) && !egui::Popup::is_any_open(ui.ctx()) {
        let delta = ui.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                -5.
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                5.
            } else {
                0.
            }
        });
        if delta != 0. {
            player.position = (player.position + delta).clamp(0., duration);
            request = true;
        }
    }
    let x = fraction(player.position / duration).mul_add(rail.width(), rail.left());
    let y = rail.center().y;
    ui.painter().hline(rail.x_range(), y, Stroke::new(4., Color32::from_white_alpha(42)));
    ui.painter().hline(rail.left()..=x, y, Stroke::new(4., c.accent));
    for &mark in &player.clip.marks {
        if mark.is_finite() && (0.0..=duration).contains(&mark) {
            let at = fraction(mark / duration).mul_add(rail.width(), rail.left());
            ui.painter().vline(at, y - 4.5..=y + 4.5, Stroke::new(2., c.fg));
        }
    }
    ui.painter().circle_filled(
        pos2(x, y),
        if seek.hovered() || seek.dragged() { 7. } else { 5.5 },
        c.accent,
    );
    if let Some(pos) = seek.hover_pos() {
        let t = f64::from(((pos.x - rail.left()) / rail.width()).clamp(0., 1.)) * duration;
        seek.on_hover_text(format_duration_mmss(t));
    }
    if request {
        player.pending_seek = Some(Instant::now());
        commands.push(UiCommand::Player(PlayerCommand::Seek(player.seek_time())));
    }
}

fn audio_controls(ui: &mut Ui, area: Rect, p: &Playback, c: Colors, commands: &mut Vec<UiCommand>) {
    if p.tracks == 0 {
        label(ui, area.right_center(), Align2::RIGHT_CENTER, "Без звука", 13., false, c.sub);
        return;
    }
    let mute = Rect::from_center_size(area.right_center() - vec2(117., 0.), vec2(34., 34.));
    let slider =
        Rect::from_min_max(mute.right_top() + vec2(7., 0.), area.right_bottom() - vec2(5., 0.));
    if p.tracks > 1 {
        let width = (mute.left() - area.left() - 10.).clamp(83., 145.);
        let track_rect = Rect::from_center_size(
            mute.left_center() - vec2(width / 2. + 8., 0.),
            vec2(width, 34.),
        );
        let name = |n: u32| inspect::track_name(p, n);
        let current = name(p.track);
        let selected = if width < 122. {
            format!("№ {}", p.track.saturating_add(1))
        } else {
            current.clone()
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(track_rect), |ui| {
            ui.spacing_mut().interact_size.y = 34.;
            ui.spacing_mut().button_padding = vec2(9., 6.);
            egui::ComboBox::from_id_salt("clip-tracks")
                .selected_text(tr(ui, selected))
                .width(width)
                .truncate()
                .show_ui(ui, |ui| {
                    for idx in 0..p.tracks {
                        if ui.selectable_label(idx == p.track, tr(ui, name(idx))).clicked()
                            && idx != p.track
                        {
                            commands.push(UiCommand::Player(PlayerCommand::Track(idx)));
                        }
                    }
                })
                .response
                .on_hover_text(tr(ui, current));
        });
    }
    let silent = p.muted || p.volume <= 0.;
    if Action::new("", if silent { "muted" } else { "volume" })
        .kind(Kind::Ghost)
        .draw(ui, mute, c, "player-mute")
        .on_hover_text(tr(ui, if silent { "Включить звук" } else { "Выключить звук" }))
        .clicked()
    {
        if p.volume <= 0. {
            commands.push(UiCommand::Player(PlayerCommand::Volume(0.75)));
        }
        commands.push(UiCommand::Player(PlayerCommand::Mute(!silent)));
    }
    let mut volume = fraction(p.volume);
    let response = ui
        .interact(
            slider.expand2(vec2(5., 0.)),
            ui.make_persistent_id("player-volume"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if (response.clicked() || response.dragged() || response.drag_stopped())
        && let Some(pos) = response.interact_pointer_pos()
    {
        volume = ((pos.x - slider.left()) / slider.width()).clamp(0., 1.);
        if p.muted {
            commands.push(UiCommand::Player(PlayerCommand::Mute(false)));
        }
        commands.push(UiCommand::Player(PlayerCommand::Volume(f64::from(volume))));
    }
    let y = slider.center().y;
    let x = volume.mul_add(slider.width(), slider.left());
    let fill = if p.muted { c.sub } else { c.accent };
    ui.painter().hline(slider.x_range(), y, Stroke::new(3., Color32::from_white_alpha(46)));
    ui.painter().hline(slider.left()..=x, y, Stroke::new(3., fill));
    ui.painter().circle_filled(pos2(x, y), 5., fill);
    response.on_hover_text(tr(ui, format!("Громкость {:.0}%", 100. * volume)));
}

fn step_shortcuts(ctx: &Context, p: &Playback, commands: &mut Vec<UiCommand>) {
    if !p.paused
        || p.ended
        || p.duration <= 0.
        || ctx.text_edit_focused()
        || egui::Popup::is_any_open(ctx)
    {
        return;
    }
    let mut delta = 0_i32;
    ctx.input_mut(|input| {
        input.events.retain(|evt| {
            let egui::Event::Key {
                key,
                physical_key,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
                ..
            } = evt
            else {
                return true;
            };
            // Prefer physical comma/period (Б/Ю on a Russian keyboard).
            match physical_key.unwrap_or(*key) {
                egui::Key::Comma => delta = delta.saturating_sub(1),
                egui::Key::Period => delta = delta.saturating_add(1),
                _ => return true,
            }
            false
        });
    });
    if delta != 0 {
        commands.push(UiCommand::Player(PlayerCommand::Step(delta.clamp(-64, 64))));
    }
}

fn transport(
    ui: &mut Ui,
    player: &mut ClipPlayer,
    p: &Playback,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) -> bool {
    ui.add_space(9.);
    let start = ui.next_widget_position();
    let panel = Rect::from_min_size(start, vec2(ui.available_width(), 83.));
    glass(ui, panel, c.accent.gamma_multiply(0.16), Color32::from_white_alpha(11), 15);
    ui.painter().rect_stroke(panel, 15, Stroke::new(1., c.line), StrokeKind::Inside);
    ui.painter().hline(
        panel.x_range().shrink(16.),
        panel.top() + 1.,
        Stroke::new(1., Color32::from_white_alpha(28)),
    );
    let mut play = false;
    if !player.dragging {
        step_shortcuts(ui.ctx(), p, commands);
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(panel.shrink2(vec2(12., 5.))), |ui| {
        timeline(ui, player, c, commands);
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 43.), Sense::hover());
        let toggle = Rect::from_center_size(row.left_center() + vec2(19., 0.), vec2(38., 38.));
        let (glyph, hint) = if p.paused && !p.ended {
            ("play", "Продолжить")
        } else {
            ("pause", "Пауза")
        };
        play = Action::new("", glyph)
            .kind(Kind::Primary)
            .draw(ui, toggle, c, "player-toggle")
            .on_hover_text(tr(ui, format!("{hint} · Пробел")))
            .clicked();
        let paused = p.paused && !p.ended;
        let compact = paused && p.tracks > 1 && row.width() < 455.;
        let mut start = toggle.right_center() + vec2(if compact { 5. } else { 12. }, 0.);
        let end = row.right() - if p.tracks > 1 { 229. } else { 142. };
        if paused && end - start.x >= 90. {
            let size = if compact { 28. } else { 32. };
            for (delta, icon, hint) in [
                (-1, "step-back", "Предыдущий кадр · , (Б)"),
                (1, "step-next", "Следующий кадр · . (Ю)"),
            ] {
                let area = Rect::from_center_size(start + vec2(size * 0.5, 0.), vec2(size, 34.));
                if Action::new("", icon)
                    .kind(Kind::Tinted)
                    .draw(ui, area, c, icon)
                    .on_hover_text(tr(ui, hint))
                    .clicked()
                {
                    player.click_deadline = None;
                    commands.push(UiCommand::Player(PlayerCommand::Step(delta)));
                }
                start.x += size + if compact { 3. } else { 5. };
            }
        }
        let time = if paused {
            let ms =
                Duration::try_from_secs_f64(player.position).unwrap_or_default().subsec_millis();
            format!("{}.{ms:03}", format_duration_mmss(player.position))
        } else {
            format!(
                "{} / {}",
                format_duration_mmss(player.position),
                format_duration_mmss(player.clip.duration)
            )
        };
        if end - start.x >= 42. {
            let time_rect = Rect::from_min_max(pos2(start.x, row.top()), pos2(end, row.bottom()));
            clipped(ui, time_rect, &time, if compact { 11.5 } else { 13. }, true, c.fg);
        }
        let audio = Rect::from_min_max(pos2((start.x + 113.).min(end), row.top()), row.max);
        audio_controls(ui, audio, p, c, commands);
    });
    ui.advance_cursor_after_rect(panel);
    play
}

fn trim_row(
    ui: &mut Ui,
    title: &str,
    point: &mut f64,
    at_frame: &mut bool,
    limit: f64,
    position: f64,
    c: Colors,
) {
    let old = *point;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
    label(ui, row.left_center(), Align2::LEFT_CENTER, title, 13.5, true, c.fg);
    let now = Rect::from_center_size(row.right_center() - vec2(66., 0.), vec2(132., 32.));
    let number = Rect::from_center_size(now.left_center() - vec2(55., 0.), vec2(90., 32.));
    let track = Rect::from_min_max(row.min + vec2(64., 0.), number.left_bottom() - vec2(12., 0.));
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = track.width();
        ui.place(
            track,
            egui::Slider::new(point, 0.0..=limit).show_value(false).trailing_fill(true),
        );
    });
    ui.place(
        number,
        egui::DragValue::new(point)
            .speed(0.01)
            .min_decimals(3)
            .max_decimals(6)
            .range(0.0..=limit)
            .suffix(tr(ui, " с")),
    );
    if Action::new("Текущий кадр", "").draw(ui, now, c, ("trim-here", title)).clicked() {
        *point = position;
        *at_frame = true;
    } else if (*point - old).abs() > f64::EPSILON {
        *at_frame = false;
    }
}

fn trim_range(
    ui: &mut Ui,
    player: &mut ClipPlayer,
    p: &Playback,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    if player.clip.duration <= 0. {
        return;
    }
    ui.add_space(5.);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
    let r = Rect::from_min_size(row.min, vec2(194., 34.));
    let copy = Rect::from_center_size(row.right_center() - vec2(82., 0.), vec2(164., 32.));
    inspect::toggle(ui, row, player, p, c, commands);
    if Action::new("Копировать файл", "")
        .kind(Kind::Tinted)
        .draw(ui, copy, c, "clip-copy-file")
        .on_hover_text(tr(
            ui,
            "Скопировать исходное видео со всеми дорожками для вставки через Ctrl+V",
        ))
        .clicked()
    {
        commands.push(UiCommand::CopyFile(player.clip.path.clone()));
    }
    let expand = hit(ui, r, "show-trim", true);
    icon(
        ui.painter(),
        r.left_center() + vec2(8., 0.),
        if player.trim_open { "down" } else { "right" },
        16.,
        c.accent,
    );
    label(
        ui,
        r.left_center() + vec2(22., 0.),
        Align2::LEFT_CENTER,
        "Сохранить фрагмент",
        14.,
        true,
        c.accent,
    );
    if expand.clicked() {
        player.trim_open = !player.trim_open;
    }
    inspect::details(ui, player, p, c, commands);
    if !player.trim_open {
        return;
    }
    ui.add_space(8.);
    let duration = player.clip.duration;
    trim_row(
        ui,
        "Начало",
        &mut player.trim_start,
        &mut player.at_frames[0],
        duration,
        player.position,
        c,
    );
    ui.add_space(6.);
    trim_row(
        ui,
        "Конец",
        &mut player.trim_end,
        &mut player.at_frames[1],
        duration,
        player.position,
        c,
    );
}

fn edit_controls(
    ui: &mut Ui,
    player: &mut ClipPlayer,
    p: &Playback,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    ui.horizontal(|ui| {
        ui.colored_label(c.fg, egui::RichText::new(tr(ui, "Экспорт")).strong().size(16.));
        ui.weak(tr(ui, "·  Копия рядом с оригиналом"));
    });
    ui.add_space(8.);
    let mixing = |edit: Option<Edit>| edit.is_some_and(|e| matches!(e.audio, Soundtrack::Mix(_)));
    let was_mixing = mixing(player.share);
    export::options(ui, player, p, c);
    if !was_mixing && mixing(player.share) && matches!(p.check, crate::ClipCheck::Unchecked) {
        commands.push(UiCommand::Player(PlayerCommand::Inspect));
    }
    let valid = player.valid_range() && player.share.is_none_or(Edit::valid);
    if !player.valid_range() {
        ui.label(
            egui::RichText::new(tr(ui, "Конец фрагмента должен быть позже начала."))
                .size(13.)
                .color(RED),
        );
    } else if !valid {
        ui.colored_label(
            RED,
            tr(ui, "Поднимите громкость хотя бы одной дорожки или выберите «Без звука»."),
        );
    } else if player.share.is_none() {
        ui.label(
            egui::RichText::new(tr(
                ui,
                "Без перекодирования. Начало может сместиться к предыдущему ключевому кадру.",
            ))
            .size(13.)
            .color(c.sub),
        );
    }
}

fn export_footer(
    ui: &mut Ui,
    player: &ClipPlayer,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) -> bool {
    let valid = player.valid_range() && player.share.is_none_or(Edit::valid);
    ui.add_space(6.);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.), Sense::hover());
    ui.painter().hline(row.x_range(), row.top(), Stroke::new(1., c.line));
    let r = Rect::from_center_size(row.right_center() + vec2(-88., 3.), vec2(176., 40.));
    let format = match player.share {
        Some(Edit { portrait: Some(_), .. }) => "MP4  ·  9:16",
        Some(_) => "MP4",
        None => "Быстрая копия",
    };
    let duration = (player.trim_end - player.trim_start).max(0.);
    let summary = Rect::from_min_max(row.min + vec2(0., 6.), r.left_bottom() - vec2(10., 0.));
    clipped(ui, summary, &format!("{duration:.3} с  ·  {format}"), 13.5, true, c.sub);
    let kind = if valid { Kind::Primary } else { Kind::Disabled };
    let title = if player.share.is_some() {
        "Сохранить MP4"
    } else {
        "Сохранить копию"
    };
    if Action::new(title, "").kind(kind).draw(ui, r, c, "trim-copy").clicked() && valid {
        if let Some(edit) = player.share {
            commands.push(UiCommand::ShareClip {
                path: player.clip.path.clone(),
                start: player.trim_start,
                end: player.trim_end,
                edit: Edit { at_frames: player.at_frames, ..edit },
            });
            return true;
        }
        commands.push(UiCommand::TrimClip {
            path: player.clip.path.clone(),
            start: player.trim_start,
            end: player.trim_end,
        });
        return true;
    }
    false
}

fn title_bar(
    ui: &mut Ui,
    clip: &ClipInfo,
    c: Colors,
    commands: &mut Vec<UiCommand>,
    expand: &mut bool,
) -> bool {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::hover());
    let badge = Rect::from_center_size(row.left_center() + vec2(19., 0.), vec2(38., 38.));
    glass(ui, badge, c.accent.gamma_multiply(0.23), c.accent.gamma_multiply(0.055), 12);
    ui.painter().rect_stroke(
        badge,
        12,
        Stroke::new(1., c.accent.gamma_multiply(0.24)),
        StrokeKind::Inside,
    );
    icon(ui.painter(), badge.center(), "film", 21., c.accent);
    let button = |i: f32| {
        Rect::from_center_size(row.right_center() - vec2(i.mul_add(44., 18.), 0.), vec2(36., 36.))
    };
    let caption = Rect::from_min_max(
        badge.right_top() + vec2(12., 0.),
        button(3.).left_bottom() - vec2(10., 0.),
    );
    clipped_raw(
        ui,
        caption.translate(vec2(0., -10.)),
        &clip_title(clip, language(ui.ctx())),
        16.,
        true,
        c.fg,
    );
    let (day, time) = readable_date(&clip.date, language(ui.ctx()));
    clipped(
        ui,
        caption.translate(vec2(0., 10.)),
        &format!("{}  ·  {day}  {time}  ·  {}", container_name(clip), format_bytes(clip.size)),
        12.5,
        false,
        c.sub,
    );
    ui.interact(caption, ui.make_persistent_id("clip-name"), Sense::hover())
        .on_hover_text(&clip.name);
    *expand |= Action::new("", "expand")
        .kind(Kind::Tinted)
        .draw(ui, button(3.), c, "fullscreen")
        .on_hover_text(tr(ui, "Во весь экран · F или двойной щелчок"))
        .clicked();
    if Action::new("", "folder")
        .kind(Kind::Ghost)
        .draw(ui, button(2.), c, "show-clip")
        .on_hover_text(tr(ui, "Показать в папке"))
        .clicked()
    {
        commands.push(UiCommand::ShowInFolder(clip.path.clone()));
    }
    if Action::new("", "external")
        .kind(Kind::Ghost)
        .draw(ui, button(1.), c, "play-clip")
        .on_hover_text(tr(ui, "Открыть во внешнем плеере"))
        .clicked()
    {
        commands.push(UiCommand::PlayExternal(clip.path.clone()));
        return true;
    }
    Action::new("", "close")
        .draw(ui, button(0.), c, "close-viewer")
        .on_hover_text(tr(ui, "Закрыть · Esc"))
        .clicked()
}

fn marks(ui: &mut Ui, player: &mut ClipPlayer, c: Colors, commands: &mut Vec<UiCommand>) {
    if player.clip.marks.is_empty() {
        return;
    }
    ui.add_space(8.);
    egui::ScrollArea::horizontal().id_salt("clip-marks").show(ui, |ui| {
        ui.horizontal(|ui| {
            for (idx, &mark) in player.clip.marks.iter().enumerate() {
                if !mark.is_finite() || !(0.0..=player.clip.duration).contains(&mark) {
                    continue;
                }
                let (r, _) = ui.allocate_exact_size(vec2(88., 30.), Sense::hover());
                if Action::new(&format_duration_mmss(mark), "flag")
                    .kind(Kind::Tinted)
                    .draw(ui, r, c, ("jump-marker", idx))
                    .on_hover_text(tr(ui, "К метке"))
                    .clicked()
                {
                    player.position = mark;
                    player.pending_seek = Some(Instant::now());
                    commands.push(UiCommand::Player(PlayerCommand::Seek(player.seek_time())));
                }
            }
        });
    });
}

fn toggle_playback(p: &Playback, commands: &mut Vec<UiCommand>) {
    if p.ended {
        commands.push(UiCommand::Player(PlayerCommand::Seek(0.)));
    }
    commands.push(UiCommand::Player(PlayerCommand::Pause(!p.paused && !p.ended)));
}

fn player_frame(ui: &mut Ui, width: f32, height: f32, c: Colors) {
    ui.set_width(width);
    // Modal's default area height (400 pt) otherwise becomes the scroll viewport
    // ceiling, including on subsequent passes and when resizing a previous clip.
    ui.set_max_height(height);
    let top = ui.min_rect().left_top();
    let header = Rect::from_min_size(top - vec2(16., 12.), vec2(width + 32., 72.));
    glass(ui, header, c.accent.gamma_multiply(0.08), Color32::TRANSPARENT, 20);
    ui.painter().hline(
        top.x..=top.x + width,
        header.top(),
        Stroke::new(1., Color32::from_white_alpha(28)),
    );
    ui.spacing_mut().item_spacing.y = 0.;
    // Keep the transparent player dark and legible, including its menus in the light theme.
    let v = ui.visuals_mut();
    v.override_text_color = Some(c.fg);
    v.window_fill = Color32::from_rgb(35, 34, 52);
    v.extreme_bg_color = c.field;
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.open,
        &mut v.widgets.active,
    ] {
        w.bg_fill = Color32::from_rgb(50, 49, 69);
        w.weak_bg_fill = Color32::from_rgba_unmultiplied(195, 191, 255, 22);
        w.fg_stroke.color = c.fg;
        w.bg_stroke = Stroke::new(1., c.line);
    }
}

const NOTICE_HEIGHT: f32 = 28.;

fn player_notice(ui: &mut Ui, text: &str) {
    ui.add_space(4.);
    let (row, hover) =
        ui.allocate_exact_size(vec2(ui.available_width(), NOTICE_HEIGHT - 4.), Sense::hover());
    let tint = Color32::from_rgb(255, 199, 134);
    ui.painter().rect_filled(row, 8, tint.gamma_multiply(0.08));
    clipped(ui, row.shrink2(vec2(8., 0.)), text, 12., false, tint);
    hover.on_hover_text(tr(ui, text));
}

fn restart_on_end(
    playback: Option<&Playback>,
    player: &mut ClipPlayer,
    commands: &mut Vec<UiCommand>,
    first_command: usize,
) {
    // The native player rewinds on resume after MediaEnded. A snapshot can span
    // several egui passes until the worker acknowledges that one command.
    if playback.is_some_and(|p| p.ended && p.error.is_none())
        && !player.restart_sent
        && !player.dragging
    {
        player.restart_sent = true;
        if commands.iter().skip(first_command).all(|cmd| {
            !matches!(
                cmd,
                UiCommand::Player(
                    PlayerCommand::Pause(_) | PlayerCommand::Seek(_) | PlayerCommand::Step(_)
                )
            )
        }) {
            commands.push(UiCommand::Player(PlayerCommand::Pause(false)));
        }
    }
}

fn player_notices<'a>(state: &UiState, available: Option<&'a Playback>) -> [Option<&'a str>; 2] {
    let system_audio = state.status.active
        && state.live.as_ref().is_some_and(|s| s.audio == "system")
        && available.is_some_and(|p| !p.muted && p.volume > 0. && p.tracks > 0);
    [
        available.and_then(|p| p.warning.as_deref()),
        system_audio.then_some("Звук плеера может попасть в запись Windows"),
    ]
}

fn fullscreen_chrome(ui: &Ui, screen: Rect, player: &ClipPlayer, c: Colors) -> bool {
    let header = Rect::from_min_size(
        screen.min + vec2(22., 20.),
        vec2((screen.width() - 44.).min(610.), 50.),
    );
    ui.painter().rect_filled(header, 16, Color32::from_rgba_unmultiplied(15, 15, 24, 225));
    ui.painter().rect_stroke(header, 16, Stroke::new(1., c.line), StrokeKind::Inside);
    let back = Rect::from_center_size(header.right_center() - vec2(80., 0.), vec2(144., 36.));
    let caption =
        Rect::from_min_max(header.min + vec2(18., 0.), back.left_bottom() - vec2(10., 0.));
    clipped_raw(ui, caption, &clip_title(&player.clip, language(ui.ctx())), 15., true, c.fg);
    Action::new("В окно", "collapse")
        .key("Esc")
        .kind(Kind::Tinted)
        .draw(ui, back, c, "exit-fullscreen")
        .on_hover_text(tr(ui, "В оконный режим · Esc или F"))
        .clicked()
}

fn controls_visible(
    ctx: &Context,
    player: &mut ClipPlayer,
    p: Option<&Playback>,
    panel: Rect,
    overlay: bool,
) -> bool {
    let (now, active) = ctx.input(|input| {
        (
            input.time,
            input.pointer.any_down()
                || input.pointer.delta() != egui::Vec2::ZERO
                || input.pointer.hover_pos().is_some_and(|p| panel.contains(p))
                || input.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })),
        )
    });
    if active
        || player.dragging
        || egui::Popup::is_any_open(ctx)
        || p.is_none_or(|p| p.error.is_some() || p.warning.is_some() || (p.paused && !p.ended))
    {
        player.last_input = Some(now);
    }
    let remaining = 2.4 - (now - *player.last_input.get_or_insert(now));
    if remaining > 0. {
        ctx.request_repaint_after(Duration::from_secs_f64(remaining));
        true
    } else {
        // A passive overlay shares the game's pointer. Never ask winit to
        // suppress that cursor when the player controls fade away.
        if !overlay && ctx.input(|i| i.focused) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        false
    }
}

pub(crate) fn fullscreen(
    app: &mut VoidUi,
    ui: &mut Ui,
    state: &UiState,
    commands: &mut Vec<UiCommand>,
) {
    let Some(player) = &mut app.player_dialog else { return };
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    let playback = state.playback.as_ref().filter(|p| p.path == player.clip.path);
    let start = commands.len();
    if let Some(p) = playback {
        player.update(p);
    }
    let c = colors("glass", &state.settings.accent);
    let mut exit = fullscreen_key(&ctx, true);
    let response = video(ui, playback, screen, c, true, None);
    let available = playback.filter(|p| p.error.is_none());
    let mut toggle = video_input(&ctx, response.as_ref(), player, &mut exit);
    let notices = player_notices(state, available);
    let mut height = 106.;
    for _ in notices.iter().flatten() {
        height += NOTICE_HEIGHT;
    }
    let width = (screen.width() - 44.).min(1000.);
    let panel = Rect::from_center_size(
        screen.center_bottom() - vec2(0., 22. + height / 2.),
        vec2(width, height),
    );
    if controls_visible(&ctx, player, playback, panel, state.overlay) {
        exit |= fullscreen_chrome(ui, screen, player, c);
        if let Some(p) = available {
            ui.painter().rect_filled(panel, 19, Color32::from_rgba_unmultiplied(10, 10, 18, 230));
            let bounds = panel.shrink2(vec2(10., 0.));
            let mut controls = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("fullscreen-controls")
                    .max_rect(bounds)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            controls.spacing_mut().item_spacing.y = 0.;
            controls.visuals_mut().override_text_color = Some(c.fg);
            controls.visuals_mut().window_fill = Color32::from_rgb(35, 34, 52);
            toggle |= transport(&mut controls, player, p, c, commands);
            for text in notices.into_iter().flatten() {
                player_notice(&mut controls, text);
            }
        }
    }
    if toggle && let Some(p) = available {
        toggle_playback(p, commands);
    }
    restart_on_end(playback, player, commands, start);
    if exit {
        app.set_player_fullscreen(&ctx, state.overlay, false);
    }
}

const INSPECTOR_WIDTH: f32 = 380.;
const PLAYER_GUTTER: f32 = 16.;

struct PlayerLayout<'a> {
    playback: Option<&'a Playback>,
    notices: [Option<&'a str>; 2],
    c: Colors,
    image_height: f32,
    controls: f32,
    split: bool,
}

impl PlayerLayout<'_> {
    fn draw(
        &self,
        ui: &mut Ui,
        player: &mut ClipPlayer,
        expand: &mut bool,
        commands: &mut Vec<UiCommand>,
    ) -> bool {
        let Some(p) = self.playback.filter(|p| p.error.is_none()) else {
            let (screen, _) = ui
                .allocate_exact_size(vec2(ui.available_width(), self.image_height), Sense::hover());
            video(ui, self.playback, screen, self.c, false, None);
            if self.playback.is_some() {
                ui.add_space(12.);
                let (r, _) = ui.allocate_exact_size(vec2(202., 38.), Sense::hover());
                if Action::new("Внешний плеер", "external")
                    .kind(Kind::Tinted)
                    .draw(ui, r, self.c, "external-fallback")
                    .clicked()
                {
                    commands.push(UiCommand::PlayExternal(player.clip.path.clone()));
                    return true;
                }
            } else {
                ui.add_space(self.controls - 76.);
            }
            return false;
        };
        if self.split {
            let left = ui.available_width() - INSPECTOR_WIDTH - PLAYER_GUTTER;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = PLAYER_GUTTER;
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(left, 0.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(left);
                            ui.spacing_mut().item_spacing.x = 7.;
                            self.preview(ui, player, p, expand, commands);
                        },
                    );
                    if player.trim_open {
                        ui.allocate_ui_with_layout(
                            vec2(INSPECTOR_WIDTH, 0.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(INSPECTOR_WIDTH);
                                ui.spacing_mut().item_spacing.x = 6.;
                                Frame::new()
                                    .inner_margin(12)
                                    .corner_radius(16)
                                    .fill(self.c.accent.gamma_multiply(0.07))
                                    .stroke(Stroke::new(1., self.c.line))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        edit_controls(ui, player, p, self.c, commands);
                                    });
                            },
                        );
                    }
                });
            });
        } else {
            self.preview(ui, player, p, expand, commands);
            if player.trim_open {
                ui.add_space(12.);
                edit_controls(ui, player, p, self.c, commands);
            }
        }
        false
    }

    fn preview(
        &self,
        ui: &mut Ui,
        player: &mut ClipPlayer,
        p: &Playback,
        expand: &mut bool,
        commands: &mut Vec<UiCommand>,
    ) {
        let (screen, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), self.image_height), Sense::hover());
        let focus = if player.trim_open {
            player.share.as_mut().and_then(|edit| edit.portrait.as_mut())
        } else {
            None
        };
        let response = video(ui, Some(p), screen, self.c, false, focus);
        let mut toggle = video_input(ui.ctx(), response.as_ref(), player, expand);
        toggle |= transport(ui, player, p, self.c, commands);
        if toggle {
            toggle_playback(p, commands);
        }
        marks(ui, player, self.c, commands);
        for text in self.notices.iter().flatten() {
            player_notice(ui, text);
        }
        let was_open = player.trim_open;
        trim_range(ui, player, p, self.c, commands);
        if player.trim_open && !was_open && !p.paused && !p.ended {
            commands.push(UiCommand::Player(PlayerCommand::Pause(true)));
        }
    }
}
pub fn render_player(
    ui_state: &mut VoidUi,
    ctx: &Context,
    state: &UiState,
    commands: &mut Vec<UiCommand>,
) {
    let Some(mut player) = ui_state.player_dialog.take() else {
        return;
    };
    let playback = state.playback.as_ref().filter(|p| p.path == player.clip.path);
    let first_command = commands.len();
    if let Some(p) = playback {
        player.update(p);
    }
    let c = colors("glass", &state.settings.accent);
    let height = (ctx.content_rect().height() - 70.).max(260.);
    let available = playback.filter(|p| p.error.is_none());
    let notices = player_notices(state, available);
    let mut expand = fullscreen_key(ctx, false);
    let mut controls = if player.clip.marks.is_empty() { 207. } else { 247. };
    for _ in notices.iter().flatten() {
        controls += NOTICE_HEIGHT;
    }
    let editing = player.trim_open && available.is_some();
    let width = if editing {
        (ctx.content_rect().width() - 86.).clamp(430., 1000.)
    } else {
        (ctx.content_rect().width() - 86.)
            .clamp(430., 960.)
            .min(((height - controls) * 16. / 9.).max(530.))
    };
    let split = editing && width >= 830.;
    let footer = if editing { 54. } else { 0. };
    let edit_height = if split {
        92.
    } else if editing {
        178.
    } else {
        0.
    };
    let report_height = if player.show_check { 177. } else { 0. };
    let screen_width = if split { width - INSPECTOR_WIDTH - PLAYER_GUTTER } else { width };
    let image_height = (height - controls - edit_height - report_height - footer)
        .clamp(138., screen_width * 9. / 16.);
    let layout = PlayerLayout { playback, notices, c, image_height, controls, split };
    let mut close = false;
    let modal = Modal::new(Id::unique("gallery-player"))
        .backdrop_color(if state.overlay {
            Color32::TRANSPARENT
        } else {
            Color32::from_rgba_unmultiplied(3, 3, 12, 182)
        })
        .frame(
            Frame::new()
                .inner_margin(egui::Margin::symmetric(18, 14))
                .fill(Color32::from_rgba_unmultiplied(24, 24, 38, 223))
                .corner_radius(22)
                .stroke(Stroke::new(1.2, Color32::from_white_alpha(60))),
        )
        .show(ctx, |ui| {
            player_frame(ui, width, height, c);
            close |= title_bar(ui, &player.clip, c, commands, &mut expand);
            ui.add_space(12.);
            egui::ScrollArea::vertical()
                .max_height(height - 52. - footer)
                .auto_shrink([false, true])
                .id_salt(("player", &player.clip.path, editing))
                .show(ui, |ui| {
                    close |= layout.draw(ui, &mut player, &mut expand, commands);
                });
            if editing && player.trim_open {
                close |= export_footer(ui, &player, c, commands);
            }
        });
    if close || modal.should_close() {
        commands.push(UiCommand::Player(PlayerCommand::Close));
    } else {
        restart_on_end(playback, &mut player, commands, first_command);
        ui_state.player_dialog = Some(player);
        if expand {
            ui_state.set_player_fullscreen(ctx, state.overlay, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ClipInfo {
        ClipInfo {
            id: "one".into(),
            name: "VOID_Clip_1.mp4".into(),
            path: "one.mp4".into(),
            game: "deadlock.exe".into(),
            marks: vec![5.],
            duration: 8.,
            date: "2026-04-04T10:10:23+03:00".into(),
            size: 1000,
        }
    }

    #[test]
    fn hover_seek_is_delayed_throttled_and_off_in_potato_mode() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let mut state = UiState { clips: vec![sample()].into(), ..Default::default() };
        Arc::make_mut(&mut state.thumbnails).insert(sample().path, egui::TextureId::User(350));
        let mut frame = |time, state: &UiState| {
            let mut out = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(560., 500.))),
                events: vec![egui::Event::PointerMoved(pos2(70., 165.))],
                time: Some(time),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| render(&mut app, ui, state, &mut out))
                .drop_without_applying_deltas();
            out
        };
        assert!(frame(0., &state).is_empty());
        assert!(frame(0.1, &state).is_empty());
        assert!(matches!(frame(0.50, &state).as_slice(), [UiCommand::Scrub(_, _)]));
        assert!(frame(0.51, &state).is_empty());
        state.settings.potato = true;
        assert!(frame(1., &state).is_empty());
        assert!(frame(2., &state).is_empty());
    }

    #[test]
    fn cards_show_local_dates_and_clip_type() {
        let clip = sample();
        assert_eq!(clip_title(&clip, Language::Russian), "Deadlock · Клип");
        assert_eq!(compact_date(&clip), "04.04.2026  ·  10:10");
        assert_eq!(
            readable_date(&clip.date, Language::Russian),
            ("4 апреля 2026 г.".into(), "10:10".into())
        );
        assert_eq!(readable_date("invalid", Language::Russian).0, "Без даты");
        for (lang, date, title) in [
            (Language::English, "April 4, 2026", "Deadlock · Clip"),
            (Language::Chinese, "2026年4月4日", "Deadlock · 片段"),
            (Language::Persian, "4 آوریل 2026", "Deadlock · کلیپ"),
        ] {
            assert_eq!(readable_date(&clip.date, lang), (date.into(), "10:10".into()));
            assert_eq!(clip_title(&clip, lang), title);
            let external =
                ClipInfo { name: "Захват.webm".into(), game: String::new(), ..clip.clone() };
            assert_eq!(clip_title(&external, lang), "Захват");
        }
    }

    #[test]
    fn player_starts_at_zero_even_with_marks_and_discards_stale_snapshots() {
        let mut state = VoidUi::new();
        let clip = sample();
        let commands = state.open_player(&clip);
        assert!(
            matches!(commands.as_slice(),[UiCommand::Player(PlayerCommand::Open{at_secs,..})] if at_secs.abs()<f64::EPSILON)
        );
        let ctx = Context::default();
        let snapshot = UiState {
            playback: Some(Playback { path: "stale.mp4".into(), ..snapshot() }),
            ..UiState::default()
        };
        ctx.run_ui(egui::RawInput::default(), |_| {
            render_player(&mut state, &ctx, &snapshot, &mut Vec::new());
        })
        .drop_without_applying_deltas();
        let mut player = state.player_dialog.unwrap();
        assert!(player.position.abs() < f64::EPSILON);
        player.position = 8.;
        assert!(player.seek_time() < 8.);
        assert!(player.valid_range());
        player.trim_start = player.trim_end;
        assert!(!player.valid_range());
    }

    fn snapshot() -> Playback {
        Playback {
            path: sample().path,
            texture: Some(egui::TextureId::User(50)),
            size: [1920, 1080],
            position: 6.,
            duration: 8.,
            paused: false,
            ended: false,
            volume: 0.75,
            muted: false,
            tracks: 3,
            track: 0,
            check: crate::ClipCheck::Unchecked,
            error: None,
            warning: None,
        }
    }

    #[test]
    fn physical_frame_shortcuts_step_only_on_pause_and_outside_editors() {
        let ctx = Context::default();
        let mut p = snapshot();
        let mut commands = Vec::new();
        let mut frame = |p: &Playback, key, modifiers, editor| {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: egui::Key::B,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            });
            ctx.run_ui(input, |ui| {
                if editor {
                    ui.text_edit_singleline(&mut String::new()).request_focus();
                }
                step_shortcuts(&ctx, p, &mut commands);
            })
            .drop_without_applying_deltas();
            std::mem::take(&mut commands)
        };
        assert!(frame(&p, egui::Key::Comma, egui::Modifiers::NONE, false).is_empty());
        p.paused = true;
        assert!(matches!(
            frame(&p, egui::Key::Period, egui::Modifiers::NONE, false).as_slice(),
            [UiCommand::Player(PlayerCommand::Step(1))]
        ));
        assert!(matches!(
            frame(&p, egui::Key::Comma, egui::Modifiers::NONE, false).as_slice(),
            [UiCommand::Player(PlayerCommand::Step(-1))]
        ));
        assert!(frame(&p, egui::Key::Comma, egui::Modifiers::CTRL, false).is_empty());
        let _ = frame(&p, egui::Key::B, egui::Modifiers::NONE, true);
        assert!(frame(&p, egui::Key::Period, egui::Modifiers::NONE, true).is_empty());
    }

    #[test]
    fn play_button_can_also_restart_a_finished_clip() {
        let p = Playback { ended: true, ..snapshot() };
        let mut commands = Vec::new();
        toggle_playback(&p, &mut commands);
        assert!(
            matches!(commands.as_slice(),[UiCommand::Player(PlayerCommand::Seek(t)),UiCommand::Player(PlayerCommand::Pause(false))]if t.abs()<f64::EPSILON)
        );
    }

    #[test]
    fn end_restarts_once_per_edge_and_pause_stays_paused() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let _ = app.open_player(&sample());
        let mut draw = |ended, paused| {
            let mut commands = Vec::new();
            let state = UiState {
                playback: Some(Playback { paused, ended, ..snapshot() }),
                ..UiState::default()
            };
            ctx.run_ui(egui::RawInput::default(), |_| {
                render_player(&mut app, &ctx, &state, &mut commands);
            })
            .drop_without_applying_deltas();
            commands
        };
        for _ in 0..2 {
            assert!(draw(false, true).is_empty());
            assert!(draw(false, false).is_empty());
            assert!(matches!(
                draw(true, true).as_slice(),
                [UiCommand::Player(PlayerCommand::Pause(false))]
            ));
            assert!(draw(true, true).is_empty());
        }
    }

    #[test]
    fn gallery_preloads_only_nearby_missing_images_and_allows_folder_changes() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let clips = (0..1500)
            .map(|i| ClipInfo { path: format!("{i}.mp4").into(), ..sample() })
            .collect::<Vec<_>>();
        let mut state = UiState { clips: clips.into(), ..Default::default() };
        state.status.active = true;
        Arc::make_mut(&mut state.thumbnails).insert("0.mp4".into(), egui::TextureId::User(350));
        let mut frame = |events| {
            let mut commands = Vec::new();
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(560., 520.))),
                events,
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| {
                render(&mut app, ui, &state, &mut commands);
            })
            .drop_without_applying_deltas();
            commands
        };
        let out = frame(vec![]);
        assert!((1..=8).contains(&out.len()), "{out:?}");
        assert!(
            out.iter().all(|cmd| matches!(cmd,UiCommand::Thumbnail(p) if !p.ends_with("0.mp4")))
        );
        let pos = pos2(492., 19.);
        let click = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos)]);
        frame(vec![click(true)]);
        let result = frame(vec![click(false)]);
        assert!(result.iter().any(|cmd| matches!(cmd, UiCommand::PickFolder)));
    }

    #[test]
    fn legacy_recordings_keep_the_original_name_and_show_the_file_type() {
        let mut clip = ClipInfo {
            name: "Deadlock 2026.01.01 - 18.37.30.10.DVR.WEBM".into(),
            game: "deadlock".into(),
            duration: 0.,
            ..sample()
        };
        assert_eq!(clip_title(&clip, Language::Russian), "Deadlock 2026.01.01 - 18.37.30.10.DVR");
        assert_eq!(duration_or_format(&clip), "WEBM");
        "Boss fight.Mp4".clone_into(&mut clip.name);
        assert_eq!(clip_title(&clip, Language::Russian), "Deadlock · Boss fight");
        assert_eq!(duration_or_format(&clip), "MP4");
        clip.game.clear();
        assert_eq!(clip_title(&clip, Language::Russian), "Boss fight");
        let mut player = ClipPlayer::open(&clip);
        player.update(&snapshot());
        assert!(player.valid_range());
        assert_eq!(duration_or_format(&player.clip), "00:08");
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn fullscreen_owns_only_the_active_viewport_and_esc_restores_the_player() {
        use egui::{Key, ViewportCommand};
        for overlay in [false, true] {
            let ctx = Context::default();
            let state = UiState { overlay, playback: Some(snapshot()), ..UiState::default() };
            let mut app = VoidUi::new();
            let _ = app.open_player(&sample());
            let draw = |app: &mut VoidUi, key: Option<Key>| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1920., 1080.))),
                    events: key.into_iter().map(key_event).collect(),
                    ..Default::default()
                };
                let mut commands = Vec::new();
                let output = ctx.run_ui(input, |ui| {
                    commands.extend(app.render(ui, &state));
                    if overlay && app.player_fullscreen() {
                        assert_eq!(
                            app.overlay_surfaces(&ctx),
                            (vec![[0, 0, 1920, 1080, 0]], vec![])
                        );
                    }
                });
                let native =
                    output.viewport_output.values().flat_map(|v| &v.commands).find_map(|cmd| {
                        match cmd {
                            ViewportCommand::Fullscreen(on) => Some(*on),
                            _ => None,
                        }
                    });
                output.drop_without_applying_deltas();
                (commands, native)
            };
            for _ in 0..3 {
                let _ = draw(&mut app, None);
            }
            let (commands, native) = draw(&mut app, Some(Key::F));
            assert!(app.player_fullscreen());
            assert!(commands.is_empty());
            assert_eq!(native, (!overlay).then_some(true));
            let _ = draw(&mut app, None);
            let (commands, _) = draw(&mut app, Some(Key::Space));
            assert!(matches!(commands.as_slice(), [UiCommand::Player(PlayerCommand::Pause(true))]));
            let (commands, native) = draw(&mut app, Some(Key::Escape));
            assert!(commands.is_empty());
            assert_eq!(native, (!overlay).then_some(false));
            assert!(!app.player_fullscreen() && app.player_dialog.is_some());
        }
    }

    #[test]
    fn fullscreen_buttons_pause_seek_and_return_to_the_same_clip() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        let ctx = Context::default();
        let state = UiState { overlay: true, playback: Some(snapshot()), ..Default::default() };
        let mut app = VoidUi::new();
        let _ = app.open_player(&sample());
        app.set_player_fullscreen(&ctx, true, true);
        let mut click = |pos| {
            let press = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            let mut commands = Vec::new();
            for events in
                [vec![], vec![Event::PointerMoved(pos)], vec![press(true)], vec![press(false)]]
            {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1920., 1080.))),
                    events,
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| commands.extend(app.render(ui, &state)))
                    .drop_without_applying_deltas();
            }
            commands
        };
        let pause = click(pos2(501., 1013.));
        assert!(
            matches!(pause.as_slice(), [UiCommand::Player(PlayerCommand::Pause(true))]),
            "{pause:?}"
        );
        let seek = click(pos2(960., 979.));
        assert!(
            matches!(seek.as_slice(), [UiCommand::Player(PlayerCommand::Seek(t))] if (*t - 4.).abs() < 0.02),
            "{seek:?}"
        );
        assert!(click(pos2(552., 45.)).is_empty());
        assert!(!app.player_fullscreen());
        assert_eq!(app.player_dialog.as_ref().unwrap().clip.path, sample().path);
    }

    #[test]
    fn double_click_changes_presentation_without_pausing() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        let ctx = Context::default();
        let state = UiState { playback: Some(snapshot()), ..Default::default() };
        let mut app = VoidUi::new();
        let _ = app.open_player(&sample());
        let pos = pos2(480., 260.);
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let mut draw = |events| {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960., 690.))),
                events,
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| {
                let cmds = app.render(ui, &state);
                assert!(cmds.is_empty(), "{cmds:?}");
            })
            .drop_without_applying_deltas();
        };
        for _ in 0..4 {
            draw(vec![]);
        }
        draw(vec![Event::PointerMoved(pos)]);
        for _ in 0..2 {
            draw(vec![button(true)]);
            draw(vec![button(false)]);
        }
        for _ in 0..24 {
            draw(vec![]);
        }
        assert!(app.player_fullscreen());
    }

    #[test]
    fn space_and_escape_control_only_the_player_in_both_viewports() {
        for overlay in [false, true] {
            let mut app = VoidUi::new();
            let state = UiState { overlay, playback: Some(snapshot()), ..UiState::default() };
            let ctx = Context::default();
            let _ = app.open_player(&sample());
            let mut key = |key: Option<egui::Key>| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(960., 690.))),
                    events: key
                        .into_iter()
                        .map(|key| egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        })
                        .collect(),
                    ..Default::default()
                };
                let mut commands = Vec::new();
                ctx.run_ui(input, |ui| commands.extend(app.render(ui, &state)))
                    .drop_without_applying_deltas();
                commands
            };
            for _ in 0..3 {
                assert!(key(None).is_empty());
            }
            let pause = key(Some(egui::Key::Space));
            assert!(
                matches!(pause.as_slice(), [UiCommand::Player(PlayerCommand::Pause(true))]),
                "{pause:?}"
            );
            let seek = key(Some(egui::Key::ArrowLeft));
            assert!(
                matches!(seek.as_slice(),[UiCommand::Player(PlayerCommand::Seek(t))]if (*t-1.).abs()<f64::EPSILON),
                "{seek:?}"
            );
            let close = key(Some(egui::Key::Escape));
            assert!(
                matches!(close.as_slice(), [UiCommand::Player(PlayerCommand::Close)]),
                "{close:?}"
            );
            assert!(app.player_dialog.is_none());
        }
    }

    #[test]
    fn narrow_player_keeps_both_warnings_readable_and_controls_active() {
        let ctx = Context::default();
        let mut app = VoidUi::new();
        let _ = app.open_player(&sample());
        let warning = "Не удалось переключить дорожку";
        let mut state = UiState {
            live: Some(void_core::Settings { audio: "system".into(), ..Default::default() }),
            playback: Some(Playback { warning: Some(warning.into()), ..snapshot() }),
            ..UiState::default()
        };
        state.status.active = true;
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(516., 600.));
        let mut draw = || {
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |_| {
                render_player(&mut app, &ctx, &state, &mut Vec::new());
            })
        };
        for _ in 0..3 {
            draw().drop_without_applying_deltas();
        }
        let output = draw();
        let row = |title: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else { return None };
                    if text.galley.text() != title {
                        return None;
                    }
                    assert!(!text.galley.elided, "{title}");
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    assert!(
                        shape.clip_rect.intersect(screen).contains_rect(rect),
                        "{title}: {rect:?}"
                    );
                    Some(rect)
                })
                .unwrap_or_else(|| panic!("missing player row: {title}"))
        };
        let audio = row("Звук плеера может попасть в запись Windows");
        assert!(row(warning).bottom() < audio.top());
        assert!(audio.bottom() < row("Сохранить фрагмент").top());
        output.drop_without_applying_deltas();
    }

    #[test]
    fn modal_fits_video_and_transport_without_scrolling() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        for (size, overlay) in
            [(vec2(800., 520.), false), (vec2(960., 690.), false), (vec2(1920., 1080.), true)]
        {
            for with_marks in [false, true] {
                let mut clip = sample();
                if !with_marks {
                    clip.marks.clear();
                }
                let ctx = Context::default();
                let mut app = VoidUi::new();
                app.tab = Tab::Gallery;
                let _ = app.open_player(&clip);
                let state = UiState {
                    clips: vec![clip].into(),
                    playback: Some(snapshot()),
                    overlay,
                    ..UiState::default()
                };
                let screen = Rect::from_min_size(pos2(0., 0.), size);
                let mut mask = Vec::new();
                let mut draw = |events| {
                    let mut commands = Vec::new();
                    ctx.run_ui(
                        RawInput { screen_rect: Some(screen), events, ..Default::default() },
                        |ui| {
                            commands.extend(app.render(ui, &state));
                            if overlay {
                                mask = app.overlay_regions(&ctx);
                            }
                        },
                    )
                    .drop_without_applying_deltas();
                    commands
                };
                for _ in 0..5 {
                    assert!(draw(vec![]).is_empty());
                }
                let bounds =
                    ctx.memory(|m| m.area_rect(Id::unique("gallery-player"))).expect("player area");
                assert!(screen.contains_rect(bounds), "{size:?} {bounds:?}");
                // Click the play button below the complete 16:9 video in the actual modal.
                let media_height = (size.y - 70. - if with_marks { 247. } else { 207. }).min(540.);
                let pos = bounds.left_top() + vec2(50., 67. + media_height + 61.);
                let below = if with_marks { 123. } else { 83. };
                assert!(pos.y + below <= bounds.bottom(), "{size:?} {bounds:?} {pos:?}");
                let click = |pressed| Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                };
                draw(vec![Event::PointerMoved(pos)]);
                draw(vec![click(true)]);
                let commands = draw(vec![click(false)]);
                assert!(
                    matches!(commands.as_slice(), [UiCommand::Player(PlayerCommand::Pause(true))]),
                    "{size:?} {bounds:?} {pos:?} {commands:?}"
                );
                if overlay {
                    let logical = |v: i32| f32::from(i16::try_from(v).unwrap());
                    assert!(
                        mask.iter().any(|&[l, t, r, b, _]| Rect::from_min_max(
                            pos2(logical(l), logical(t)),
                            pos2(logical(r), logical(b))
                        )
                        .contains(pos)),
                        "{mask:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn transport_hitboxes_pause_seek_mute_and_change_volume() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        let ctx = Context::default();
        let mut player = ClipPlayer::open(&sample());
        let paused = std::cell::Cell::new(false);
        let mut click = |x, y| {
            let status = Playback { paused: paused.get(), ..snapshot() };
            let mut commands = Vec::new();
            let pos = pos2(x, y);
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            for events in
                [vec![], vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]]
            {
                ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(620., 350.))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        if transport(
                            ui,
                            &mut player,
                            &status,
                            colors("glass", "violet"),
                            &mut commands,
                        ) {
                            toggle_playback(&status, &mut commands);
                        }
                    },
                )
                .drop_without_applying_deltas();
            }
            commands
        };
        let play = click(31., 61.);
        assert!(
            matches!(play.as_slice(), [UiCommand::Player(PlayerCommand::Pause(true))]),
            "{play:?}"
        );
        let mute = click(491., 61.);
        assert!(
            matches!(mute.as_slice(), [UiCommand::Player(PlayerCommand::Mute(true))]),
            "{mute:?}"
        );
        let level = click(559., 61.);
        assert!(
            matches!(level.as_slice(),[UiCommand::Player(PlayerCommand::Volume(v))]if (*v-0.5).abs()<0.02),
            "{level:?}"
        );
        let seek = click(310., 27.);
        assert!(
            matches!(seek.as_slice(),[UiCommand::Player(PlayerCommand::Seek(t))]if (*t-4.).abs()<0.02),
            "{seek:?}"
        );
        paused.set(true);
        assert!(matches!(click(78., 61.).as_slice(), [UiCommand::Player(PlayerCommand::Step(-1))]));
        assert!(matches!(click(115., 61.).as_slice(), [UiCommand::Player(PlayerCommand::Step(1))]));
    }

    #[test]
    fn player_buttons_choose_original_copy_trim_or_size_limited_export() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        let ctx = Context::default();
        let mut player = ClipPlayer::open(&sample());
        let p = Playback { paused: true, track: 1, ..snapshot() };
        let mut draw = |events, title: &str| {
            let mut commands = Vec::new();
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(430., 600.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    let c = colors("glass", "violet");
                    trim_range(ui, &mut player, &p, c, &mut commands);
                    if player.trim_open {
                        edit_controls(ui, &mut player, &p, c, &mut commands);
                        export_footer(ui, &player, c, &mut commands);
                    }
                },
            );
            let hit = output.shapes.iter().find_map(|s| {
                let egui::Shape::Text(t) = &s.shape else { return None };
                (t.galley.text() == title).then(|| t.pos + t.galley.size() * 0.5)
            });
            output.drop_without_applying_deltas();
            (hit, commands)
        };
        let mut click = |title: &str| {
            let (at, _) = draw(Vec::new(), title);
            let pos = at.unwrap_or_else(|| panic!("Missing {title}"));
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            draw(vec![Event::PointerMoved(pos)], "");
            draw(vec![button(true)], "");
            draw(vec![button(false)], "").1
        };
        assert!(
            matches!(click("Копировать файл").as_slice(),[UiCommand::CopyFile(path)] if *path==sample().path)
        );
        assert!(click("Сохранить фрагмент").is_empty());
        assert!(matches!(click("Сохранить копию").as_slice(), [UiCommand::TrimClip { .. }]));
        assert!(click("Для Discord").is_empty());
        assert!(matches!(
            click("Сохранить MP4").as_slice(),
            [UiCommand::ShareClip {
                edit: Edit {
                    limit_mb: Some(10),
                    audio: Soundtrack::Track(1),
                    portrait: None,
                    at_frames: [false, false]
                },
                ..
            }]
        ));
        assert!(click("Точная обрезка").is_empty());
        assert!(click("Текущий кадр").is_empty());
        assert!(click("Вертикально 9:16").is_empty());
        assert!(matches!(click("Микшер").as_slice(), [UiCommand::Player(PlayerCommand::Inspect)]));
        assert!(matches!(
            click("Сохранить MP4").as_slice(),
            [UiCommand::ShareClip {
                edit: Edit {
                    limit_mb: None,
                    audio: Soundtrack::Mix([0, 100, 0, 0]),
                    portrait: Some(50),
                    at_frames: [true, false]
                },
                ..
            }]
        ));
    }

    #[test]
    fn editor_keeps_save_visible_and_preserves_paused_bounds_in_both_viewports() {
        for overlay in [false, true] {
            let ctx = Context::default();
            let mut app = VoidUi::new();
            let _ = app.open_player(&sample());
            assert!(app.preview_clip_tools(true));
            let player = app.player_dialog.as_mut().unwrap();
            player.trim_start = 0.450_001;
            player.trim_end = 6.123_456;
            let state = UiState {
                overlay,
                playback: Some(Playback { paused: true, ..snapshot() }),
                ..UiState::default()
            };
            for (w, h) in [
                (516., 480.),
                (560., 480.),
                (760., 580.),
                (900., 640.),
                (916., 650.),
                (960., 690.),
                (1920., 1080.),
            ] {
                let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h));
                for frame in 0..5 {
                    let mut commands = Vec::new();
                    let output = ctx.run_ui(
                        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                        |_| render_player(&mut app, &ctx, &state, &mut commands),
                    );
                    assert!(commands.is_empty(), "{commands:?}");
                    if frame == 4 {
                        let mut buttons = 0;
                        for shape in &output.shapes {
                            let egui::Shape::Text(text) = &shape.shape else { continue };
                            if text.galley.text() == "Сохранить MP4" {
                                let rect = Rect::from_min_size(text.pos, text.galley.size());
                                assert!(!text.galley.elided);
                                assert!(
                                    shape.clip_rect.intersect(screen).contains_rect(rect),
                                    "{w}×{h}, overlay={overlay}, button={rect:?}"
                                );
                                buttons += 1;
                            }
                        }
                        assert_eq!(buttons, 1, "save button at {w}×{h}, overlay={overlay}");
                    }
                    output.drop_without_applying_deltas();
                }
                let p = app.player_dialog.as_ref().unwrap();
                assert!((p.trim_start - 0.450_001).abs() < 1e-9);
                assert!((p.trim_end - 6.123_456).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn search_placeholder_and_query_share_inset_and_vertical_center() {
        let ctx = Context::default();
        crate::theme::windows_fonts(&ctx);
        crate::theme::apply_theme(&ctx, "glass", "violet");
        let mut app = VoidUi::new();
        let state = UiState::default();
        for width in [560., 690., 908.] {
            for (query, expected) in [("", "Игра, дата или имя файла"), ("osu!", "osu!")]
            {
                query.clone_into(&mut app.search);
                let mut origin = egui::Pos2::ZERO;
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(width);
                    origin = ui.next_widget_position();
                    render(&mut app, ui, &state, &mut Vec::new());
                });
                let rect = output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == expected && !t.galley.elided => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                });
                output.drop_without_applying_deltas();
                let rect = rect.expect("visible search text");
                assert!((rect.left() - origin.x - 12.).abs() <= 1., "{expected}: {rect:?}");
                assert!((rect.center().y - origin.y - 19.).abs() <= 1., "{expected}: {rect:?}");
            }
        }
    }

    #[test]
    fn compact_gallery_and_expanded_player_render_without_decoding_other_clips() {
        let ctx = Context::default();
        let mut ui_state = VoidUi::new();
        ui_state.tab = Tab::Gallery;
        let state = UiState {
            clips: vec![sample()].into(),
            playback: Some(snapshot()),
            partials_count: 1,
            ..UiState::default()
        };
        let mut commands = Vec::new();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(800., 520.))),
            ..Default::default()
        };
        for query in ["", "4 апреля", "неизвестная игра"] {
            query.clone_into(&mut ui_state.search);
            ctx.run_ui(input(), |ui| {
                ui.set_width(560.);
                render(&mut ui_state, ui, &state, &mut commands);
            })
            .drop_without_applying_deltas();
        }
        assert!(
            !commands.is_empty()
                && commands
                    .iter()
                    .all(|cmd| matches!(cmd,UiCommand::Thumbnail(path) if path==&sample().path))
        );
        commands.clear();
        open_clip(&mut ui_state, &sample(), &mut commands);
        ui_state.player_dialog.as_mut().unwrap().trim_open = true;
        for _ in 0..3 {
            ctx.run_ui(input(), |_| render_player(&mut ui_state, &ctx, &state, &mut commands))
                .drop_without_applying_deltas();
        }
        assert!(ui_state.player_dialog.as_ref().unwrap().trim_open);
        assert!(matches!(commands.as_slice(), [UiCommand::Player(PlayerCommand::Open { .. })]));
    }

    #[test]
    fn gallery_and_binding_rows_click_once_without_horizontal_overflow() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        for width in [560., 690.] {
            for gallery in [true, false] {
                let mut ui_state = VoidUi::new();
                let state = UiState {
                    clips: vec![sample()].into(),
                    thumbnails: Arc::new(std::collections::HashMap::from([(
                        sample().path,
                        egui::TextureId::User(501),
                    )])),
                    ..UiState::default()
                };
                let mut commands = Vec::new();
                let ctx = Context::default();
                crate::theme::apply_theme(&ctx, "glass", "violet");
                let pos = pos2(width - 74., if gallery { 130. } else { 165. });
                let click = |pressed| Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                };
                for events in
                    [vec![], vec![Event::PointerMoved(pos)], vec![click(true)], vec![click(false)]]
                {
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width, 690.))),
                        events,
                        ..RawInput::default()
                    };
                    ctx.run_ui(input, |ui| {
                        if gallery {
                            render(&mut ui_state, ui, &state, &mut commands);
                        } else {
                            crate::views::hotkeys::render(&mut ui_state, ui, &state, &mut commands);
                        }
                        assert!(ui.min_rect().width() <= width + 1., "{:?}", ui.min_rect());
                    })
                    .drop_without_applying_deltas();
                }
                if gallery {
                    assert!(
                        matches!(
                            commands.as_slice(),
                            [UiCommand::Player(PlayerCommand::Open { .. })]
                        ),
                        "{commands:?}"
                    );
                    assert!(ui_state.player_dialog.is_some());
                } else {
                    assert!(
                        matches!(commands.as_slice(), [UiCommand::SetEditingHotkeys(true)]),
                        "{commands:?}"
                    );
                    assert!(ui_state.hotkey_dialog.is_some());
                }
            }
        }
    }
}
