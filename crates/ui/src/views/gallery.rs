//! Local clip library. Only the opened clip asks the host to decode a frame.
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike};
use egui::{
    Align2, Color32, Context, Frame, Id, Modal, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use void_core::ClipInfo;

use crate::{
    PreviewFrame, Tab, UiCommand, UiState, VoidUi,
    design::{Action, Kind, card, clipped, glass, hit, label, shell},
    format_bytes, format_duration_mmss,
    icons::icon,
    theme::{Colors, RED, colors},
};

#[derive(Debug, Clone)]
pub(crate) struct ClipPlayer {
    clip: ClipInfo,
    position: f64,
    trim_open: bool,
    trim_start: f64,
    trim_end: f64,
    requested_at: Instant,
}

impl ClipPlayer {
    fn open(clip: &ClipInfo) -> Self {
        let trim_end = clip.duration.max(0.);
        let position = clip.marks.first().map_or(0., |t| (t - 3.).max(0.).min(trim_end));
        Self {
            clip: clip.clone(),
            position,
            trim_open: false,
            trim_start: 0.,
            trim_end,
            requested_at: Instant::now(),
        }
    }

    fn preview_time(&self) -> f64 {
        // A seek to the container duration has no following video frame.
        self.position.min((self.clip.duration - 0.1).max(0.))
    }

    pub(crate) fn accepts(&self, frame: &PreviewFrame) -> bool {
        self.clip.path == frame.path && (self.preview_time() - frame.at_secs).abs() < 0.000_001
    }

    fn request(&mut self, state: &mut VoidUi, commands: &mut Vec<UiCommand>) {
        state.preview_texture = None;
        self.requested_at = Instant::now();
        commands.push(UiCommand::RequestPreview {
            path: self.clip.path.clone(),
            at_secs: self.preview_time(),
        });
    }

    fn valid_range(&self) -> bool {
        0. <= self.trim_start
            && self.trim_start < self.trim_end
            && self.trim_end <= self.clip.duration
    }
}

pub(crate) fn open_clip(ui_state: &mut VoidUi, clip: &ClipInfo, commands: &mut Vec<UiCommand>) {
    let mut player = ClipPlayer::open(clip);
    player.request(ui_state, commands);
    ui_state.player_dialog = Some(player);
}

fn readable_date(value: &str) -> (String, String) {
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
        return ("Без даты".into(), String::new());
    };
    let month = MONTHS.get(date.month0() as usize).copied().unwrap_or_default();
    (format!("{} {month} {} г.", date.day(), date.year()), date.format("%H:%M").to_string())
}

fn clip_title(clip: &ClipInfo) -> String {
    if clip.game.is_empty() || clip.game == "VOID" {
        return clip.name.clone();
    }
    let category = if clip.name.contains("_Session_") {
        "Запись"
    } else if clip.name.contains("_Clip_") {
        "Клип"
    } else if clip.name.contains("_Copy_") {
        "Копия"
    } else if clip.name.contains("_Recovered_") {
        "Восстановлено"
    } else {
        "Видео"
    };
    let game = clip
        .game
        .strip_suffix(".exe")
        .or_else(|| clip.game.strip_suffix(".EXE"))
        .unwrap_or(&clip.game);
    format!("{game} · {category}")
}

fn controls(
    ui: &mut Ui,
    ui_state: &mut VoidUi,
    state: &UiState,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
    let folder = Rect::from_center_size(bar.right_center() - vec2(78., 0.), vec2(156., 38.));
    let refresh = Rect::from_center_size(folder.left_center() - vec2(28., 0.), vec2(38., 38.));
    let search = Rect::from_min_max(bar.min, refresh.left_bottom() - vec2(9., 0.));
    let fill = if state.settings.theme == "glass" { c.field.gamma_multiply(0.46) } else { c.field };
    let frame = Frame::new().corner_radius(11).stroke(Stroke::new(1., c.line)).fill(fill);
    let response = ui.place(
        search,
        egui::TextEdit::singleline(&mut ui_state.search)
            .id_salt("gallery-search")
            .frame(frame)
            .hint_text("Игра, дата или имя файла")
            .margin(egui::Margin::symmetric(12, 6))
            .desired_width(f32::INFINITY)
            .align(Align2::LEFT_CENTER),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(search, 11, Stroke::new(1., c.accent), StrokeKind::Inside);
    }
    if Action::new("", "refresh")
        .draw(ui, refresh, c, "refresh-library")
        .on_hover_text("Обновить галерею")
        .clicked()
    {
        commands.push(UiCommand::Refresh);
    }
    if Action::new("Открыть папку", "folder").draw(ui, folder, c, "open-library").clicked()
    {
        commands.push(UiCommand::OpenFolder);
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

fn clip_row(
    ui: &mut Ui,
    ui_state: &mut VoidUi,
    clip: &ClipInfo,
    time: &str,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 80.), Sense::hover());
    if !ui.is_rect_visible(r) {
        return;
    }
    let response = hit(ui, r, ("clip", &clip.path), true).on_hover_text(&clip.name);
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
    if let Some((path, texture)) = &ui_state.preview_texture
        && path == &clip.path
    {
        ui.painter().image(
            texture.id(),
            thumb,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
        ui.painter().circle_filled(thumb.center(), 14., Color32::from_black_alpha(154));
        icon(ui.painter(), thumb.center(), "play", 19., Color32::WHITE);
    } else {
        glass(ui, thumb, c.accent.gamma_multiply(0.18), c.accent.gamma_multiply(0.1), 10);
        icon(ui.painter(), thumb.center(), "play", 19., c.accent);
    }
    let title = clip_title(clip);
    let mut details = format_bytes(clip.size);
    if !time.is_empty() {
        details = format!("{time} · {details}");
    }
    if !clip.marks.is_empty() {
        details.push_str(&format!(" · Меток {}", clip.marks.len()));
    }
    let w = (r.width() - 232.).max(0.);
    clipped(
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
    let duration =
        if clip.duration > 0. { format_duration_mmss(clip.duration) } else { "—".to_owned() };
    label(ui, r.right_center() - vec2(48., 0.), Align2::RIGHT_CENTER, &duration, 14., true, c.sub);
    icon(ui.painter(), r.right_center() - vec2(25., 0.), "right", 17., c.sub);
    if response.clicked() {
        open_clip(ui_state, clip, commands);
    }
}

pub fn render(ui_state: &mut VoidUi, ui: &mut Ui, state: &UiState, commands: &mut Vec<UiCommand>) {
    let c = colors(&state.settings.theme, &state.settings.accent);
    ui.spacing_mut().item_spacing.y = 0.;
    controls(ui, ui_state, state, c, commands);
    let query = ui_state.search.trim().to_lowercase();
    let mut previous_day = String::new();
    for clip in &state.clips {
        let (day, time) = readable_date(&clip.date);
        if !query.is_empty()
            && ![clip.name.as_str(), &clip.game, &clip.date, &day, &time, &clip_title(clip)]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
        {
            continue;
        }
        if previous_day != day {
            ui.add_space(21.);
            let (heading, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 21.), Sense::hover());
            label(ui, heading.left_center(), Align2::LEFT_CENTER, &day, 15., true, c.sub);
            previous_day = day;
        }
        ui.add_space(10.);
        clip_row(ui, ui_state, clip, &time, c, commands);
    }
    if previous_day.is_empty() {
        empty(ui, ui_state, c, !query.is_empty(), state.overlay, commands);
    }
    ui.add_space(12.);
}

fn preview(
    ui: &mut Ui,
    state: &VoidUi,
    player: &ClipPlayer,
    height: f32,
    commands: &mut Vec<UiCommand>,
) {
    let (screen, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Воспроизвести со звуком во внешнем плеере");
    if resp.clicked() {
        commands.push(UiCommand::PlayExternal(player.clip.path.clone()));
    }
    ui.painter().rect_filled(screen, 11, Color32::BLACK);
    if let Some((path, texture)) = &state.preview_texture
        && path == &player.clip.path
    {
        let size = texture.resolution_vec2();
        let scale = (screen.width() / size.x).min(screen.height() / size.y);
        ui.painter().image(
            texture.id(),
            Rect::from_center_size(screen.center(), scale * size),
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
        if resp.hovered() {
            ui.painter().circle_filled(screen.center(), 26., Color32::from_black_alpha(165));
            icon(ui.painter(), screen.center(), "play", 29., Color32::WHITE);
        }
    } else {
        let deadline = Duration::from_secs(3);
        let wait = deadline.saturating_sub(player.requested_at.elapsed());
        let caption = if wait.is_zero() {
            "Кадр недоступен. Нажмите, чтобы открыть видео в плеере."
        } else {
            ui.ctx().request_repaint_after(wait);
            "Загрузка кадра…"
        };
        label(
            ui,
            screen.center(),
            Align2::CENTER_CENTER,
            caption,
            14.,
            false,
            Color32::from_gray(200),
        );
    }
}

fn timeline(
    ui: &mut Ui,
    state: &mut VoidUi,
    player: &mut ClipPlayer,
    c: Colors,
    commands: &mut Vec<UiCommand>,
) {
    let duration = player.clip.duration;
    if duration <= 0. {
        return;
    }
    ui.add_space(6.);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::hover());
    let rail = Rect::from_min_max(row.min + vec2(6., 0.), row.max - vec2(125., 0.));
    let seek = ui
        .interact(
            rail.expand2(vec2(6., 0.)),
            ui.make_persistent_id("clip-scrub"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut request = false;
    if (seek.clicked() || seek.dragged() || seek.drag_stopped())
        && let Some(at) = seek.interact_pointer_pos()
    {
        let ratio = ((at.x - rail.left()) / rail.width()).clamp(0., 1.);
        player.position = f64::from(ratio) * duration;
        seek.request_focus();
    }
    if seek.clicked() || seek.drag_stopped() {
        request = true;
    }
    if seek.has_focus() {
        let delta = ui.input(|input| {
            if input.key_pressed(egui::Key::ArrowLeft) {
                -1.
            } else if input.key_pressed(egui::Key::ArrowRight) {
                1.
            } else {
                0.
            }
        });
        if delta != 0. {
            player.position = (player.position + delta).clamp(0., duration);
            request = true;
        }
    }
    let x = rail.left() + (player.position / duration) as f32 * rail.width();
    let y = rail.center().y;
    ui.painter().hline(rail.x_range(), y, Stroke::new(4., c.line));
    ui.painter().hline(rail.left()..=x, y, Stroke::new(4., c.accent));
    ui.painter().circle_filled(
        pos2(x, y),
        if seek.hovered() || seek.dragged() { 7. } else { 5.5 },
        c.accent,
    );
    let time =
        format!("{} / {}", format_duration_mmss(player.position), format_duration_mmss(duration));
    label(ui, row.right_center(), Align2::RIGHT_CENTER, &time, 13., true, c.fg);
    if !player.clip.marks.is_empty() {
        ui.add_space(4.);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            for (idx, &mark) in player.clip.marks.iter().enumerate() {
                if !mark.is_finite() || mark < 0. || mark > duration {
                    continue;
                }
                let (r, _) = ui.allocate_exact_size(vec2(86., 31.), Sense::hover());
                if Action::new(&format_duration_mmss(mark), "flag")
                    .draw(ui, r, c, ("jump-marker", idx))
                    .clicked()
                {
                    player.position = mark;
                    request = true;
                }
            }
        });
    }
    if request {
        player.request(state, commands);
    }
}

fn trim_row(ui: &mut Ui, title: &str, point: &mut f64, limit: f64, position: f64, c: Colors) {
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
        egui::DragValue::new(point).speed(0.05).fixed_decimals(2).range(0.0..=limit).suffix(" с"),
    );
    if Action::new("Текущий кадр", "").draw(ui, now, c, ("trim-here", title)).clicked() {
        *point = position;
    }
}

fn trim(ui: &mut Ui, player: &mut ClipPlayer, c: Colors, commands: &mut Vec<UiCommand>) -> bool {
    if player.clip.duration <= 0. {
        return false;
    }
    ui.add_space(5.);
    let (r, _) = ui.allocate_exact_size(vec2(194., 34.), Sense::hover());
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
    if !player.trim_open {
        return false;
    }
    let duration = player.clip.duration;
    trim_row(ui, "Начало", &mut player.trim_start, duration, player.position, c);
    ui.add_space(6.);
    trim_row(ui, "Конец", &mut player.trim_end, duration, player.position, c);
    ui.add_space(8.);
    let valid = player.valid_range();
    let hint = if valid {
        "Без перекодирования. Начало может сместиться к предыдущему ключевому кадру."
    } else {
        "Конец фрагмента должен быть позже начала."
    };
    ui.label(egui::RichText::new(hint).size(13.).color(if valid { c.sub } else { RED }));
    ui.add_space(10.);
    let (r, _) = ui.allocate_exact_size(vec2(164., 38.), Sense::hover());
    let kind = if valid { Kind::Primary } else { Kind::Disabled };
    if Action::new("Сохранить копию", "").kind(kind).draw(ui, r, c, "trim-copy").clicked() && valid
    {
        commands.push(UiCommand::TrimClip {
            path: player.clip.path.clone(),
            start: player.trim_start,
            end: player.trim_end,
        });
        return true;
    }
    false
}

pub fn render_player(ui_state: &mut VoidUi, ctx: &Context, commands: &mut Vec<UiCommand>) {
    let Some(mut player) = ui_state.player_dialog.take() else {
        return;
    };
    let c = colors(&ui_state.last_theme.0, &ui_state.last_theme.1);
    let width = (ctx.content_rect().width() - 90.).clamp(380., 710.);
    let height = (ctx.content_rect().height() - 72.).max(260.);
    let image_height = (height - 232.).clamp(154., width * 9. / 16.);
    let mut close = false;
    let modal = Modal::new(Id::unique("gallery-player"))
        .backdrop_color(Color32::from_rgba_unmultiplied(3, 3, 12, 193))
        .frame(Frame::window(&ctx.global_style()).inner_margin(egui::Margin::symmetric(20, 16)))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.;
            let (title, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
            clipped(
                ui,
                Rect::from_min_max(title.min, title.max - vec2(52., 0.)),
                &player.clip.name,
                16.,
                true,
                c.fg,
            );
            let x = Rect::from_center_size(title.right_center() - vec2(19., 0.), vec2(38., 38.));
            close |= Action::new("", "close")
                .draw(ui, x, c, "close-viewer")
                .on_hover_text("Закрыть")
                .clicked();
            ui.add_space(13.);
            egui::ScrollArea::vertical()
                .max_height(height - 51.)
                .auto_shrink([false, true])
                .id_salt(("player", &player.clip.path))
                .show(ui, |ui| {
                    preview(ui, ui_state, &player, image_height, commands);
                    timeline(ui, ui_state, &mut player, c, commands);
                    close |= trim(ui, &mut player, c, commands);
                    ui.add_space(14.);
                    let (actions, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
                    let external = Rect::from_center_size(
                        actions.right_center() - vec2(81., 0.),
                        vec2(162., 38.),
                    );
                    let reveal = Rect::from_center_size(
                        external.left_center() - vec2(96., 0.),
                        vec2(174., 38.),
                    );
                    if Action::new("Показать в папке", "folder")
                        .draw(ui, reveal, c, "show-clip")
                        .clicked()
                    {
                        commands.push(UiCommand::ShowInFolder(player.clip.path.clone()));
                    }
                    if Action::new("Внешний плеер", "play")
                        .draw(ui, external, c, "play-clip")
                        .clicked()
                    {
                        commands.push(UiCommand::PlayExternal(player.clip.path.clone()));
                    }
                });
        });
    if !close && !modal.should_close() {
        ui_state.player_dialog = Some(player);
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
    fn cards_show_local_dates_and_clip_type() {
        let clip = sample();
        assert_eq!(clip_title(&clip), "deadlock · Клип");
        assert_eq!(readable_date(&clip.date), ("4 апреля 2026 г.".into(), "10:10".into()));
        assert_eq!(readable_date("invalid").0, "Без даты");
    }

    #[test]
    fn player_starts_before_the_mark_and_discards_stale_previews() {
        let mut state = VoidUi::new();
        let mut commands = Vec::new();
        let clip = sample();
        open_clip(&mut state, &clip, &mut commands);
        assert!(
            matches!(commands.as_slice(),[UiCommand::RequestPreview{at_secs,..}] if *at_secs==2.)
        );
        let mut player = state.player_dialog.unwrap();
        let frame =
            PreviewFrame { path: clip.path, at_secs: 2., width: 1, height: 1, rgba: vec![0; 4] };
        assert!(player.accepts(&frame));
        player.position = 8.;
        assert!(!player.accepts(&frame));
        assert!(player.preview_time() < 8.);
        assert!(player.valid_range());
        player.trim_start = player.trim_end;
        assert!(!player.valid_range());
    }

    #[test]
    fn compact_gallery_and_expanded_player_render_without_decoding_other_clips() {
        let ctx = Context::default();
        let mut ui_state = VoidUi::new();
        ui_state.tab = Tab::Gallery;
        let state = UiState { clips: vec![sample()], partials_count: 1, ..UiState::default() };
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
        assert!(commands.is_empty());
        open_clip(&mut ui_state, &sample(), &mut commands);
        ui_state.player_dialog.as_mut().unwrap().trim_open = true;
        for _ in 0..3 {
            ctx.run_ui(input(), |_| render_player(&mut ui_state, &ctx, &mut commands))
                .drop_without_applying_deltas();
        }
        assert!(ui_state.player_dialog.as_ref().unwrap().trim_open);
        assert!(matches!(commands.as_slice(), [UiCommand::RequestPreview { .. }]));
    }

    #[test]
    fn gallery_and_binding_rows_click_once_without_horizontal_overflow() {
        use egui::{Event, Modifiers, PointerButton, RawInput};
        for width in [560., 690.] {
            for gallery in [true, false] {
                let mut ui_state = VoidUi::new();
                let state = UiState { clips: vec![sample()], ..UiState::default() };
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
                        matches!(commands.as_slice(), [UiCommand::RequestPreview { .. }]),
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
