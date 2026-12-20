// Module: void-replay::ui
// Purpose: Native eframe/wgpu desktop host bridging void-ui commands to void-engine Session, void-platform-win Win32 services, and background workers.
// Key items: Scan, VoidApp, extract_window_handle, launch.
// Notes: Runs background threads for window/mic/gallery/disk polling and local media playback, keeps logic() ticking when hidden in tray, manages live WDA_EXCLUDEFROMCAPTURE toggling via settings.share_overlay, and drains exports cleanly on shutdown.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use egui::{ViewportCommand, WindowLevel};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::json;
use void_core::{
    Budget, CaptureCommand, ClipInfo, MicDevice, ProcessId, Settings, Source, WindowHandle,
    validate_keys,
};
use void_engine::{Session, Status, Update};
use void_platform_win::{self as win, DesktopGuard, SingleInstanceGuard};
use void_storage::{self as files, StorageError};
use void_ui::{UiCommand, UiState, VoidUi};

use crate::{TEST_DATA, data_dir, default_output_dir, log};
mod diagnostic;
mod player;
mod player_check;
mod thumbnails;
fn overlay_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("void-floating-tools")
}
#[derive(Default)]
struct OverlayView {
    ui: VoidUi,
    snapshot: UiState,
    active: bool,
    window: WindowHandle,
    regions: Vec<[i32; 5]>,
    panes: Vec<[i32; 5]>,
    changes: u32,
}

const TRAY_COMMANDS: [Option<UiCommand>; 10] = [
    Some(UiCommand::Capture(CaptureCommand::Clip)),
    Some(UiCommand::Capture(CaptureCommand::Record)),
    Some(UiCommand::Capture(CaptureCommand::Pause)),
    Some(UiCommand::Capture(CaptureCommand::Mark)),
    None,
    None,
    None,
    Some(UiCommand::Quit),
    Some(UiCommand::Capture(CaptureCommand::Replay)),
    None,
];

static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();

fn wake() {
    if let Some(ctx) = EGUI_CTX.get() {
        ctx.request_repaint();
    }
}

fn past_instant(secs: u64) -> Instant {
    let now = Instant::now();
    now.checked_sub(Duration::from_secs(secs)).unwrap_or(now)
}

fn config_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn save_settings(settings: &Settings) -> Result<()> {
    fs::create_dir_all(data_dir())?;
    let tmp = config_path().with_extension("new");
    fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    if let Err(err) = fs::rename(&tmp, config_path()) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn capture_globally(settings: &Settings) -> bool {
    settings.source.starts_with("m:") || (settings.global && !settings.source.is_empty())
}

fn bind(settings: &Settings, game: WindowHandle, editing: bool, test: bool) -> Result<()> {
    let keys = validate_keys(&settings.keys)?;
    let fail_mask = win::bind_hotkeys(&keys, game, capture_globally(settings), editing, test);
    if fail_mask != 0 {
        let idx = usize::try_from(fail_mask.trailing_zeros().min(4)).unwrap_or(0);
        let label = settings.keys.get(idx).map_or("", String::as_str);
        anyhow::bail!("Не получается зарегистрировать {label}. Выберите другую клавишу");
    }
    Ok(())
}

struct Scan<I, O> {
    input: Sender<I>,
    output: Receiver<O>,
    busy: bool,
    next: Option<I>,
}

impl<I: Send + 'static, O: Send + 'static> Scan<I, O> {
    fn new(read: impl Fn(I) -> O + Send + 'static) -> Self {
        let (input, rx) = bounded(1);
        let (tx, output) = bounded(1);
        std::thread::spawn(move || {
            for arg in rx {
                if tx.send(read(arg)).is_err() {
                    break;
                }
            }
        });
        Self { input, output, busy: false, next: None }
    }

    fn request(&mut self, arg: I) {
        if self.busy {
            self.next = Some(arg);
        } else {
            self.busy = self.input.try_send(arg).is_ok();
        }
    }

    fn result(&mut self) -> Option<O> {
        let out = self.output.try_recv().ok()?;
        self.busy = false;
        if let Some(arg) = self.next.take() {
            self.request(arg);
        }
        Some(out)
    }
}

struct Catalog {
    dir: String,
    clips: Vec<ClipInfo>,
    partials: Vec<PathBuf>,
}

#[allow(clippy::struct_excessive_bools)]
struct VoidApp {
    ui: VoidUi,
    settings: Settings,
    live: Option<Settings>,
    sources: Vec<Source>,
    mics: Vec<MicDevice>,
    clips: Arc<Vec<ClipInfo>>,
    thumbs: Arc<Mutex<thumbnails::Thumbnails>>,
    filter_windows: Vec<WindowHandle>,
    border_permission: Option<Receiver<bool>>,
    autostart: bool,
    partials: Vec<PathBuf>,
    session: Option<Session>,
    status: Status,
    message: String,
    editing: bool,
    tx: Option<Sender<Result<String, StorageError>>>,
    results: Receiver<Result<String, StorageError>>,
    budget: Budget,
    auto_seen: u32,
    auto_path: String,
    scan: Instant,
    exporting: bool,
    panel: WindowHandle,
    overlay_window: WindowHandle,
    overlay_view: Arc<Mutex<OverlayView>>,
    from_overlay: Receiver<(UiCommand, void_ui::Tab)>,
    to_host: Sender<(UiCommand, void_ui::Tab)>,
    monitor_session: bool,
    filter_request: i32,
    sharing_active: bool,
    pending_activation: bool,
    pending_open: Option<bool>,
    notification_target: (WindowHandle, bool),
    save_after: Option<Instant>,
    diagnostic: Option<diagnostic::Check>,
    player_check: Option<player_check::Check>,
    overlay: bool,
    visible: bool,
    quitting: bool,
    windows: Scan<(), Vec<Source>>,
    inputs: Scan<(), Vec<MicDevice>>,
    library: Scan<String, Catalog>,
    disk: Scan<String, (String, Option<u64>)>,
    player: Arc<Mutex<player::Hub>>,
    render_state: Option<Arc<eframe::egui_wgpu::RenderState>>,
    free: Option<u64>,
    last_free: Instant,
    _single_guard: Option<SingleInstanceGuard>,
    desktop_guard: Option<DesktopGuard>,
}

impl VoidApp {
    fn new(
        single_guard: Option<SingleInstanceGuard>,
        desktop_guard: Option<DesktopGuard>,
        panel: WindowHandle,
        start: Option<bool>,
    ) -> Self {
        let (to_host, from_overlay) = bounded(64);
        let diagnostic = TEST_DATA.get().map(|_| diagnostic::Check::new());
        let mut settings: Settings = fs::read(config_path())
            .ok()
            .and_then(|s| {
                Settings::from_profile(&s)
                    .map(|(prefs, _)| prefs)
                    .map_err(|err| log(&format!("Профиль не прочитан · {err}")))
                    .ok()
            })
            .unwrap_or_else(|| Settings::with_default_dir(default_output_dir()));
        if settings.dir.is_empty() {
            settings.dir = default_output_dir();
        }
        if diagnostic.is_some() {
            settings =
                Settings::with_default_dir(data_dir().join("clips").to_string_lossy().into_owned());
        }
        settings.source.clear();
        settings.chat = 0;
        let auto_path = settings
            .other
            .remove("approvedAppPath")
            .and_then(|x| x.as_str().map(String::from))
            .unwrap_or_default();
        let (tx, results) = bounded(128);
        let mut app = Self {
            ui: VoidUi::new(),
            settings,
            live: None,
            sources: Vec::new(),
            mics: Vec::new(),
            clips: Arc::default(),
            thumbs: Arc::default(),
            filter_windows: Vec::new(),
            border_permission: None,
            autostart: TEST_DATA.get().is_none() && win::autostart::get().unwrap_or(false),
            partials: Vec::new(),
            session: None,
            status: Status::default(),
            message: String::new(),
            editing: false,
            tx: Some(tx),
            results,
            budget: Budget::default(),
            auto_seen: 0,
            auto_path,
            scan: past_instant(3),
            exporting: false,
            panel,
            overlay_window: WindowHandle(0),
            overlay_view: Arc::default(),
            from_overlay,
            to_host,
            monitor_session: false,
            filter_request: 0,
            sharing_active: false,
            pending_activation: false,
            pending_open: start,
            notification_target: (WindowHandle(0), false),
            save_after: None,
            diagnostic,
            player_check: None,
            overlay: false,
            visible: true,
            quitting: false,
            windows: Scan::new(|()| win::sources()),
            inputs: Scan::new(|()| win::audio::mics()),
            library: Scan::new(|dir: String| {
                let (clips, partials) = files::gallery(Path::new(&dir));
                Catalog { dir, clips, partials }
            }),
            disk: Scan::new(|dir: String| {
                let free = win::free_space(Path::new(&dir));
                (dir, free)
            }),
            player: Arc::default(),
            render_state: None,
            free: None,
            last_free: Instant::now(),
            _single_guard: single_guard,
            desktop_guard,
        };
        if app.diagnostic.is_none() {
            app.refresh();
        }
        win::set_hide_from_capture(true);
        if let Err(e) = app.sync_sharing() {
            log(&e.to_string());
        }
        if let Err(err) = app.shortcuts(false) {
            app.say(err.to_string());
        }
        app
    }

    fn control(&self, ctx: &egui::Context, cmd: void_ui::PlayerCommand) {
        if let Ok(mut hub) = self.player.lock() {
            hub.command(ctx, cmd, self.overlay);
        }
    }
    fn playback(&self) -> Option<void_ui::Playback> {
        self.player.lock().ok()?.playback.clone()
    }
    fn persist(&self) -> Result<()> {
        if TEST_DATA.get().is_some() {
            return Ok(());
        }
        let mut config = self.settings.clone();
        config.other.insert("approvedAppPath".into(), json!(&self.auto_path));
        save_settings(&config)
    }

    fn say(&mut self, text: impl Into<String>) {
        let line = text.into();
        win::notice_target(self.notification_target.0, self.notification_target.1);
        if self.settings.notifications && win::show_notice(&line) {
            self.message.clear();
        } else {
            self.message = line;
        }
    }

    fn refresh(&mut self) {
        if TEST_DATA.get().is_some() {
            return;
        }
        self.windows.request(());
        self.inputs.request(());
        self.gallery();
    }

    fn gallery(&mut self) {
        self.library.request(self.settings.dir.clone());
        self.last_free = Instant::now();
        self.disk.request(self.settings.dir.clone());
    }

    fn game_handle(&self) -> WindowHandle {
        let id = &self.live.as_ref().unwrap_or(&self.settings).source;
        self.sources
            .iter()
            .find(|s| !s.monitor && s.id == *id)
            .map_or(WindowHandle(0), Source::window_handle)
    }

    fn shortcuts(&self, test: bool) -> Result<()> {
        let mut config = self.settings.clone();
        if let Some(live) = &self.live {
            config.source.clone_from(&live.source);
        }
        bind(&config, self.game_handle(), self.editing, test)
    }

    fn export_tx(&self) -> Result<Sender<Result<String, StorageError>>> {
        self.tx.clone().context("Канал экспорта закрыт")
    }

    fn start_capture(&mut self, cmd: CaptureCommand, timestamp_us: i64) -> Result<()> {
        if let Some(session) = self.session.as_ref() {
            ensure!(session.send(cmd, timestamp_us), "Не удалось отправить команду захвата");
            return Ok(());
        }
        ensure!(
            matches!(cmd, CaptureCommand::Record | CaptureCommand::Replay),
            "Сначала включите запись или повтор"
        );
        let target = win::sources()
            .into_iter()
            .find(|x| x.id == self.settings.source)
            .context("Выберите доступное окно игры")?;
        self.settings.validate(&target, |pid| win::sources().iter().any(|x| x.pid == pid))?;
        fs::create_dir_all(&self.settings.dir).context("Не удалось открыть папку записей")?;
        let out_tx = self.export_tx()?;
        if target.monitor {
            self.apply_sharing(false)?;
            win::desktop::protect_new_glass(true);
        }
        self.monitor_session = target.monitor;
        self.reset_filter();
        self.notification_target = (target.window_handle(), target.monitor);
        self.live = Some(self.settings.clone());
        // Refresh the selected HWND even if the source scan finished on a different tick.
        if !self.sources.iter().any(|s| s.id == target.id) {
            self.sources.push(target.clone());
        }
        if let Err(err) = self.shortcuts(false) {
            self.say(err.to_string());
        }
        self.status.active = true;
        self.status.replay = matches!(cmd, CaptureCommand::Replay);
        self.status.recording = matches!(cmd, CaptureCommand::Record);
        self.session =
            Some(Session::start(self.settings.clone(), target, cmd, out_tx, self.budget.clone()));
        Ok(())
    }

    fn change_settings(&mut self, mut cfg: Settings) -> Result<()> {
        if cfg.source != self.settings.source {
            cfg.auto = false;
            if self.settings.source.starts_with("m:")
                && cfg.source.starts_with("w:")
                && cfg.audio == "system"
            {
                cfg.audio = "game".into();
            }
        }
        let previous_path = self.auto_path.clone();
        let previous_seen = self.auto_seen;
        cfg.dir.clone_from(&self.settings.dir);
        cfg.other.remove("approvedAppPath");
        if cfg.keys != self.settings.keys {
            bind(&cfg, self.game_handle(), false, true)?;
        }
        if cfg.auto && (!self.settings.auto || self.settings.source != cfg.source) {
            let item = self
                .sources
                .iter()
                .find(|s| s.id == cfg.source && !s.monitor && !s.path.is_empty())
                .context("Для автозаписи нужно выбрать окно игры с доступным путём")?;
            self.auto_path.clone_from(&item.path);
            self.auto_seen = item.pid;
            cfg.auto_exe.clone_from(&item.exe);
        } else if !cfg.auto {
            self.auto_path.clear();
            self.auto_seen = 0;
            cfg.auto_exe.clear();
        }
        if self.settings.share_overlay && !cfg.share_overlay {
            self.apply_sharing(false)?;
        }
        if self.settings.notifications != cfg.notifications {
            if cfg.notifications {
                win::notice_target(WindowHandle(0), false);
                let _ = win::show_notice("Уведомления включены");
            } else {
                win::hide_notice();
            }
        }
        let update_keys = cfg.keys != self.settings.keys
            || cfg.global != self.settings.global
            || cfg.source != self.settings.source;
        if cfg.keys != self.settings.keys {
            self.editing = false;
        }
        let previous = std::mem::replace(&mut self.settings, cfg);
        let result = (|| -> Result<()> {
            if update_keys {
                self.shortcuts(false)?;
            }
            if self.overlay && !update_keys {
                self.save_after = Some(Instant::now() + Duration::from_millis(220));
            } else {
                self.persist()?;
                self.save_after = None;
            }
            Ok(())
        })();
        if let Err(err) = result {
            self.settings = previous;
            self.auto_path = previous_path;
            self.auto_seen = previous_seen;
            if update_keys {
                let _ = self.shortcuts(false);
            }
            return Err(err);
        }
        self.sync_sharing()
    }
    fn reset_filter(&mut self) {
        self.status.overlay_filter = 0;
        self.filter_windows.clear();
        self.filter_request = win::request_overlay_filter(&[]);
    }
    fn apply_sharing(&mut self, allow: bool) -> Result<()> {
        self.sharing_active = false;
        if !allow {
            win::desktop::share_glass(false);
        }
        let panel = win::overlay_affinity(self.panel, allow);
        let overlay = if self.overlay && self.overlay_window.0 != 0 {
            win::overlay_affinity(self.overlay_window, allow)
        } else {
            0
        };
        let toast = win::desktop::share_notice(allow);
        if panel != 0 || overlay != 0 || !toast {
            if allow {
                let _ = self.apply_sharing(false);
            }
            anyhow::bail!(
                "Не удалось настроить показ окон VOID · панель {panel}, оверлей {overlay}, уведомления {toast}"
            );
        }
        if allow {
            win::desktop::share_glass(true);
        }
        self.sharing_active = allow;
        Ok(())
    }
    fn sync_sharing(&mut self) -> Result<()> {
        let mut group = win::desktop::capture_windows();
        group.push(self.panel);
        if self.overlay && self.overlay_window.0 != 0 {
            group.push(self.overlay_window);
        }
        let changed = self.filter_windows != group;
        if self.monitor_session
            && self.settings.share_overlay
            && (changed || self.filter_request == 0)
        {
            // Exclusions replace the entire list. Protect all windows while WGC
            // switches the session, including toasts and newly added backdrops.
            self.apply_sharing(false)?;
            self.status.overlay_filter = 0;
            self.filter_request = win::request_overlay_filter(&group);
        }
        self.filter_windows = group;
        let allow = self.settings.share_overlay
            && (!self.monitor_session
                || (self.filter_request > 0 && self.status.overlay_filter == self.filter_request));
        if changed || allow != self.sharing_active {
            self.apply_sharing(allow)?;
        }
        Ok(())
    }
    fn sync_overlay(&mut self, ctx: &egui::Context) {
        if !self.overlay {
            return;
        }
        let Some(hwnd) = win::find_overlay() else {
            return;
        };
        if hwnd != self.overlay_window {
            self.set_visible(ctx, false, false);
            self.say("Окно оверлея изменилось. Откройте его ещё раз.");
            return;
        }
        let activated = self.pending_activation;
        if activated {
            self.pending_activation = false;
            if !win::desktop::clear_overlay_background(hwnd) {
                self.set_visible(ctx, false, false);
                self.say("Не удалось подготовить прозрачный фон оверлея.");
                return;
            }
            win::activate_panel();
        }
        let snap = self.snapshot(true);
        if let Ok(mut view) = self.overlay_view.lock() {
            // A first paint may have run with the native viewport still hidden.
            if activated {
                view.regions.clear();
            }
            view.active = true;
            view.snapshot = snap;
        }
        ctx.request_repaint_of(overlay_id());
    }
    fn set_visible(&mut self, ctx: &egui::Context, visible: bool, overlay: bool) {
        if self.editing {
            self.editing = false;
            let _ = self.shortcuts(false);
        }
        if let Ok(mut hub) = self.player.lock() {
            hub.close();
        }
        self.ui.reset_transient();
        if self.overlay {
            let _ = win::overlay_affinity(self.overlay_window, false);
            ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Visible(false));
            if let Ok(mut view) = self.overlay_view.lock() {
                view.active = false;
                view.snapshot = UiState::default();
                view.ui.reset_transient();
            }
            if !visible {
                win::restore_focus();
            }
            win::set_root(self.panel);
            self.overlay = false;
            self.reset_filter();
        }
        self.pending_activation = false;
        if visible && overlay {
            let Some(hwnd) = win::find_overlay_hidden() else {
                self.say("Окно оверлея ещё не готово. Повторите вызов.");
                return;
            };
            if win::overlay_affinity(hwnd, false) != 0 {
                self.say("Windows не смогла защитить оверлей от записи.");
                return;
            }
            self.overlay_window = hwnd;
            win::set_root(hwnd);
            let target = self.live.as_ref().unwrap_or(&self.settings);
            let (id, monitor) = self
                .sources
                .iter()
                .find(|s| s.id == target.source)
                .map_or((WindowHandle(0), false), |s| (s.window_handle(), s.monitor));
            if !win::position_overlay(hwnd, id, monitor)
                || !win::desktop::set_overlay_regions(hwnd, &[], &[])
            {
                win::set_root(self.panel);
                self.say("Не удалось подготовить окно оверлея на выбранном мониторе.");
                return;
            }
            self.overlay = true;
            self.visible = true;
            self.pending_activation = true;
            self.message.clear();
            if let Ok(mut view) = self.overlay_view.lock() {
                view.active = true;
                view.snapshot = self.snapshot(true);
                view.ui = VoidUi::new();
                view.window = hwnd;
                view.regions.clear();
                view.changes = 0;
            }
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(overlay_id(), ViewportCommand::Focus);
            ctx.request_repaint_of(overlay_id());
            ctx.request_repaint();
            self.refresh();
        } else if visible {
            self.visible = true;
            self.message.clear();
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.request_repaint();
            self.pending_activation = true;
            self.refresh();
        } else {
            if let Ok(mut thumbs) = self.thumbs.lock() {
                thumbs.clear();
            }
            let fallback = TEST_DATA.get().is_none()
                && !self.desktop_guard.as_ref().is_some_and(DesktopGuard::ensure_tray);
            self.visible = fallback;
            ctx.send_viewport_cmd(ViewportCommand::Visible(fallback));
            if fallback {
                self.message =
                    "Не удалось показать значок в трее. VOID свёрнут на панель задач.".into();
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        }
    }

    fn choose_root(&mut self, dir: &Path) -> Result<()> {
        ensure!(dir.is_absolute() && dir.is_dir(), "Папка недоступна");
        let text = dir.to_str().context("Windows не смогла прочитать путь")?;
        if self.settings.dir == text {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.settings.dir, text.to_owned());
        if let Err(err) = self.persist() {
            self.settings.dir = previous;
            return Err(err);
        }
        self.clips = Arc::default();
        self.partials.clear();
        self.free = None;
        self.ui.search.clear();
        if let Ok(mut view) = self.overlay_view.lock() {
            view.ui.search.clear();
        }
        if let Ok(mut thumbs) = self.thumbs.lock() {
            thumbs.clear();
        }
        self.gallery();
        if self.status.active {
            self.say("Новая папка применяется со следующего сеанса");
        }
        Ok(())
    }
    fn handle_command(&mut self, ctx: &egui::Context, cmd: UiCommand, ts: i64) -> Result<()> {
        match cmd {
            UiCommand::TestNotice => {
                ensure!(self.settings.notifications, "Сначала включите уведомления");
                win::notice_target(WindowHandle(0), false);
                ensure!(
                    win::show_notice("Уведомления включены"),
                    "Не удалось показать уведомление"
                );
            }
            UiCommand::Refresh => self.refresh(),
            UiCommand::UpdateSettings(cfg) => self.change_settings(*cfg)?,
            UiCommand::SetEditingHotkeys(editing) => {
                self.editing = editing;
                self.shortcuts(false)?;
            }
            UiCommand::PickFolder => {
                let owner = if self.overlay { self.overlay_window } else { self.panel };
                if let Some(dir) = win::folder::pick(owner, Path::new(&self.settings.dir)) {
                    self.choose_root(&dir)?;
                }
            }
            UiCommand::Thumbnail(path) => {
                if let Ok(mut thumbs) = self.thumbs.lock() {
                    thumbs.request(ctx, &self.clips, path);
                }
            }
            UiCommand::SetAutostart(on) => {
                ensure!(TEST_DATA.get().is_none(), "Изменение автозапуска недоступно в тесте");
                win::autostart::set(on)?;
                self.autostart = win::autostart::get()?;
                ensure!(self.autostart == on, "Проверьте папку автозагрузки Windows");
                self.say(if on {
                    "VOID будет запускаться в трее при входе в Windows"
                } else {
                    "Автозапуск VOID выключен"
                });
            }
            UiCommand::AllowBorderless => {
                if self.border_permission.is_none() {
                    let request = win::video::request_borderless()?;
                    let (tx, rx) = bounded(1);
                    std::thread::Builder::new().name("void-border-permission".to_string()).spawn(
                        move || {
                            let _ = tx.try_send(request());
                            wake();
                        },
                    )?;
                    self.border_permission = Some(rx);
                }
            }
            UiCommand::Capture(cap) => self.start_capture(cap, ts)?,
            UiCommand::OpenFolder => {
                fs::create_dir_all(&self.settings.dir)?;
                if self.overlay {
                    self.set_visible(ctx, false, false);
                }
                let _ = Command::new("explorer.exe").arg(&self.settings.dir).spawn()?;
            }
            UiCommand::PlayExternal(path) => {
                if self.overlay {
                    self.set_visible(ctx, false, false);
                }
                let _ = Command::new("explorer.exe").arg(path).spawn()?;
            }
            UiCommand::ShowInFolder(path) => {
                if self.overlay {
                    self.set_visible(ctx, false, false);
                }
                let _ = Command::new("explorer.exe").arg("/select,").arg(path).spawn()?;
            }
            UiCommand::TrimClip { path, start, end } => {
                let tx = self.export_tx()?;
                std::thread::spawn(move || {
                    let _ = tx.send(files::remux(&path, Some((start, end))));
                });
                self.say("Сохраняю копию");
            }
            UiCommand::Player(control) => self.control(ctx, control),
            UiCommand::RecoverPartials => {
                ensure!(!self.status.active, "Для восстановления остановите захват");
                ensure!(!self.exporting, "Восстановление уже запущено");
                self.exporting = true;
                let list = self.partials.clone();
                let tx = self.export_tx()?;
                std::thread::spawn(move || {
                    for path in list {
                        let _ = tx.send(files::remux(&path, None));
                    }
                    let _ = tx.send(Ok("Восстановление завершено".to_owned()));
                });
            }
            UiCommand::SetOverlay(enabled) => self.set_visible(ctx, true, enabled),
            UiCommand::HideToTray => self.set_visible(ctx, false, false),
            UiCommand::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
        Ok(())
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        if self.save_after.is_some_and(|at| at <= Instant::now()) {
            self.save_after = None;
            if let Err(err) = self.persist() {
                self.say(format!("Настройки не сохранены · {err}"));
            }
        }
        if let Ok(mut thumbs) = self.thumbs.lock() {
            thumbs.poll(ctx);
        }
        if let Some(rx) = &self.border_permission
            && let Ok(allowed) = rx.try_recv()
        {
            self.border_permission = None;
            self.say(if allowed {
                "Windows разрешила захват без рамки. Перезапустите захват."
            } else {
                "Windows не разрешила отключить рамку. Захват продолжит работать."
            });
        }
        self.poll_workers();
        self.poll_session_and_auto();
        let mode = i32::from(self.status.replay)
            + 2 * i32::from(self.status.recording)
            + 4 * i32::from(self.status.paused);
        win::set_tray_mode(mode);
        self.poll_tray_actions(ctx);
        for _ in 0..64 {
            let Ok((cmd, tab)) = self.from_overlay.try_recv() else { break };
            if !self.overlay {
                continue;
            }
            if matches!(cmd, UiCommand::SetOverlay(false)) {
                self.ui.tab = tab;
            }
            if let Err(err) = self.handle_command(ctx, cmd, win::now()) {
                self.say(err.to_string());
            }
        }
        if let Err(err) = self.sync_sharing() {
            self.message = err.to_string();
        }
        self.sync_overlay(ctx);
    }

    fn poll_workers(&mut self) {
        if let Some(mics) = self.inputs.result() {
            self.mics = mics;
        }
        if let Some(catalog) = self.library.result()
            && catalog.dir == self.settings.dir
        {
            self.clips = Arc::new(catalog.clips);
            self.partials = catalog.partials;
        }
        if let Some((dir, free)) = self.disk.result()
            && dir == self.settings.dir
        {
            self.free = free;
        }
        if self.visible && self.last_free.elapsed() >= Duration::from_secs(8) {
            self.last_free = Instant::now();
            self.disk.request(self.settings.dir.clone());
        }
        while let Ok(res) = self.results.try_recv() {
            match res {
                Ok(text) => {
                    if text == "Восстановление завершено" {
                        self.exporting = false;
                    }
                    log(&text);
                    self.say(text);
                }
                Err(err) => {
                    log(&format!("Ошибка сохранения {err:#}"));
                    self.say(format!("Ошибка сохранения · {err}"));
                }
            }
            self.gallery();
        }
    }

    fn poll_session_and_auto(&mut self) {
        let updates: Vec<Update> =
            self.session.as_ref().map_or_else(Vec::new, |s| s.rx.try_iter().collect());
        for update in updates {
            match update {
                Update::State(st) => self.status = st,
                Update::Info(msg) => self.say(msg),
                Update::Log(msg) => log(&msg),
                Update::Done => {
                    self.session = None;
                    self.live = None;
                    self.monitor_session = false;
                    win::desktop::protect_new_glass(false);
                    self.reset_filter();
                    self.status = Status::default();
                    self.gallery();
                    let _ = self.shortcuts(false);
                }
            }
        }
        if self.scan.elapsed() > Duration::from_secs(2)
            && self.settings.auto
            && !self.auto_path.is_empty()
            && self.session.is_none()
        {
            self.scan = Instant::now();
            self.windows.request(());
        }
        if let Some(list) = self.windows.result() {
            let old_game = self.game_handle();
            self.sources = list;
            if self.game_handle() != old_game {
                let _ = self.shortcuts(false);
            }
            if self.settings.auto && !self.auto_path.is_empty() && self.session.is_none() {
                let mut matching = self
                    .sources
                    .iter()
                    .filter(|x| !x.monitor && x.path.eq_ignore_ascii_case(&self.auto_path));
                if let Some(found) = matching.next() {
                    if found.pid != self.auto_seen {
                        self.auto_seen = found.pid;
                        if matching.next().is_some() {
                            self.say(
                                "У игры несколько окон. Выберите нужное и начните запись вручную",
                            );
                        } else {
                            self.settings.source.clone_from(&found.id);
                            let _ = self.shortcuts(false);
                            if let Err(err) = self.start_capture(CaptureCommand::Record, win::now())
                            {
                                self.say(err.to_string());
                            }
                        }
                    }
                } else if self.auto_seen != 0 && !win::alive(ProcessId(self.auto_seen)) {
                    self.auto_seen = 0;
                }
            }
        }
    }

    fn poll_tray_actions(&mut self, ctx: &egui::Context) {
        while let Some((index, timestamp_us)) = win::poll_action() {
            if index == 16 {
                self.set_visible(ctx, true, true);
                continue;
            }
            if (10..15).contains(&index) {
                let key_idx = usize::try_from(index - 10).unwrap_or(0);
                let key_name = self.settings.keys.get(key_idx).map_or("", String::as_str);
                self.say(format!("Сочетание {key_name} занято. Измените его в разделе «Клавиши»"));
                continue;
            }
            if index == 4 {
                if self.overlay && self.visible {
                    self.set_visible(ctx, false, false);
                } else {
                    self.set_visible(ctx, true, true);
                }
                continue;
            }
            if index == 6 || index == 9 {
                if index == 9 {
                    self.ui = VoidUi::new();
                    if self.editing {
                        self.editing = false;
                        if let Err(err) = self.shortcuts(false) {
                            self.say(err.to_string());
                        }
                    }
                }
                self.set_visible(ctx, true, false);
                continue;
            }
            if let Ok(idx) = usize::try_from(index)
                && let Some(Some(cmd)) = TRAY_COMMANDS.get(idx).cloned()
                && let Err(err) = self.handle_command(ctx, cmd, timestamp_us)
            {
                self.say(err.to_string());
            }
        }
    }

    fn snapshot(&self, overlay: bool) -> UiState {
        UiState {
            settings: self.settings.clone(),
            live: self.live.clone(),
            sources: self.sources.clone(),
            mics: self.mics.clone(),
            clips: Arc::clone(&self.clips),
            thumbnails: self.thumbs.lock().map(|t| Arc::clone(&t.ids)).unwrap_or_default(),
            total_clips: self.clips.len(),
            partials_count: if self.status.active { 0 } else { self.partials.len() },
            status: self.status.clone(),
            message: self.message.clone(),
            free_bytes: self.free,
            overlay,
            exporting: self.exporting,
            sharing_active: self.sharing_active,
            autostart: self.autostart,
            playback: self.playback(),
        }
    }
    fn shutdown(&mut self) {
        self.player = Arc::default();
        if self.save_after.take().is_some()
            && let Err(err) = self.persist()
        {
            log(&format!("Настройки не сохранены · {err}"));
        }
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.tx = None;
        while let Ok(res) = self.results.recv_timeout(Duration::from_secs(60)) {
            match res {
                Ok(msg) => log(&msg),
                Err(err) => log(&format!("Ошибка завершения: {err:#}")),
            }
        }
    }
}

impl eframe::App for VoidApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.; 4]
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.quitting {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.set_visible(ctx, false, false);
        }
        if self.pending_activation && !self.overlay && self.visible {
            self.pending_activation = false;
            win::activate_panel();
        }
        if self.pending_open.is_some() && win::find_overlay_hidden().is_some() {
            let overlay = self.pending_open.take().unwrap_or(false);
            self.set_visible(ctx, overlay, overlay);
        }
        if !self.overlay
            && let Ok(mut hub) = self.player.lock()
        {
            hub.poll(frame.wgpu_render_state());
        }
        self.poll_background(ctx);
        if let Some(mut check) = self.player_check.take() {
            check.tick(self, ctx);
            self.player_check = Some(check);
        } else if let Some(mut check) = self.diagnostic.take() {
            check.tick(self, ctx);
            self.diagnostic = Some(check);
        }
        let interval = if self.save_after.is_some() {
            100
        } else if TEST_DATA.get().is_some()
            || self.pending_open.is_some()
            || self.pending_activation
        {
            45
        } else if self.status.active && self.visible {
            125
        } else if self.status.active {
            220
        } else if self.visible {
            500
        } else {
            1000
        };
        ctx.request_repaint_after(Duration::from_millis(interval));
    }
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        // Keep the child HWND available for hotkeys when the root has no paint pass.
        let shared = Arc::clone(&self.overlay_view);
        // The root viewport can be hidden and throttled by eframe. Paint and
        // control the current clip directly from the visible child instead.
        let player = Arc::downgrade(&self.player);
        let thumbs = Arc::downgrade(&self.thumbs);
        let render_state = self.render_state.clone();
        let tx = self.to_host.clone();
        let builder = egui::ViewportBuilder::default()
            .with_title("VOID · Оверлей")
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_taskbar(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_visible(self.overlay);
        ctx.show_viewport_deferred(overlay_id(), builder, move |child, _| {
            let ctx = child.ctx().clone();
            if let Ok(mut view) = shared.lock()
                && view.active
            {
                let OverlayView { ui, snapshot, .. } = &mut *view;
                let player = player.upgrade();
                if let Some(p) = &player
                    && let Ok(mut hub) = p.lock()
                {
                    hub.poll(render_state.as_deref());
                    snapshot.playback.clone_from(&hub.playback);
                }
                let actions = if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    vec![UiCommand::HideToTray]
                } else {
                    ui.render(child, snapshot)
                };
                if !actions.is_empty() {
                    let mut forward = false;
                    for cmd in actions {
                        if let UiCommand::Thumbnail(path) = cmd {
                            if let Some(thumbs) = thumbs.upgrade()
                                && let Ok(mut thumbs) = thumbs.lock()
                            {
                                thumbs.request(&ctx, &snapshot.clips, path);
                            }
                            continue;
                        }
                        forward = true;
                        if let UiCommand::Player(control) = cmd {
                            if let Some(p) = &player
                                && let Ok(mut hub) = p.lock()
                            {
                                hub.command(&ctx, control, true);
                            }
                        } else {
                            let _ = tx.try_send((cmd, ui.tab));
                        }
                    }
                    if forward {
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                }
                let (regions, panes) = ui.overlay_surfaces(&ctx);
                let tab = ui.tab;
                if !regions.is_empty()
                    && (regions != view.regions || view.panes != panes)
                    && !ctx.will_discard()
                {
                    view.panes.clone_from(&panes);
                    let hwnd = view.window;
                    view.regions.clone_from(&regions);
                    view.changes = view.changes.saturating_add(1);
                    // SetWindowRgn can synchronously send window messages. Never
                    // keep the overlay mutex or an egui memory lock across it.
                    drop(view);
                    if !win::desktop::set_overlay_regions(hwnd, &regions, &panes) {
                        log("Не удалось установить границы виджетов оверлея");
                        let _ = tx.try_send((UiCommand::HideToTray, tab));
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                }
            }
        });
        if !self.visible || self.overlay || self.pending_open.is_some() {
            return;
        }
        let snapshot = self.snapshot(false);
        let cmds = self.ui.render(root, &snapshot);
        for cmd in cmds {
            if let Err(err) = self.handle_command(&ctx, cmd, win::now()) {
                self.say(err.to_string());
            }
        }
    }
    fn on_exit(&mut self) {
        self.shutdown();
    }
}

fn extract_window_handle(cc: &eframe::CreationContext<'_>) -> WindowHandle {
    if let Ok(handle) = cc.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        return WindowHandle(usize::try_from(win32.hwnd.get()).unwrap_or(0));
    }
    WindowHandle(0)
}

#[allow(clippy::redundant_pub_crate)]
pub(crate) fn launch() -> Result<()> {
    let args = std::env::args().collect::<Vec<_>>();
    let diagnostic = matches!(
        args.get(1).map(String::as_str),
        Some("--check-ui" | "--check-player" | "--bench-player")
    );
    if diagnostic {
        let dir = PathBuf::from(args.get(2).context("Нужна папка проверки")?)
            .canonicalize()?
            .join(".void-ui-test");
        fs::create_dir_all(&dir)?;
        let _ = TEST_DATA.set(dir);
    }
    let player_check = player_check::Check::from_args(&args)?;
    let start = match args.get(1).map(String::as_str) {
        Some("--tray") => Some(false),
        Some("--overlay") => Some(true),
        _ => None,
    };
    let single_guard =
        if diagnostic { None } else { SingleInstanceGuard::acquire(start == Some(true)) };
    if cfg!(windows) && !diagnostic && single_guard.is_none() {
        return Ok(());
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(if diagnostic {
                "VOID · Проверка интерфейса"
            } else {
                "VOID//REPLAY · 0.1.12"
            })
            .with_active(!diagnostic && start.is_none())
            .with_inner_size([960.0, 690.0])
            .with_min_inner_size([800.0, 520.0])
            .with_transparent(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    #[cfg(windows)]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
        setup.instance_descriptor.backend_options.dx12.presentation_system =
            eframe::wgpu::Dx12SwapchainKind::DxgiFromVisual;
    }
    if diagnostic {
        log("UI start");
    }
    eframe::run_native(
        "VOID//REPLAY",
        options,
        Box::new(move |cc| {
            if diagnostic {
                log("UI init");
            }
            let _ = EGUI_CTX.set(cc.egui_ctx.clone());
            void_ui::theme::windows_fonts(&cc.egui_ctx);
            let hwnd = extract_window_handle(cc);
            let desktop_guard = if cfg!(windows) && hwnd.0 != 0 {
                match DesktopGuard::init(hwnd, diagnostic, wake) {
                    Ok(guard) => Some(guard),
                    Err(err) => {
                        log(&format!("DesktopGuard init failed: {err}"));
                        None
                    }
                }
            } else {
                None
            };
            let mut app = VoidApp::new(single_guard, desktop_guard, hwnd, start);
            app.render_state = cc.wgpu_render_state.clone().map(Arc::new);
            app.player_check = player_check;
            void_ui::theme::apply_theme(&cc.egui_ctx, &app.settings.theme, &app.settings.accent);
            if diagnostic {
                log("UI ready");
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|err| anyhow::anyhow!("Ошибка графического интерфейса: {err}"))?;
    ensure!(
        !diagnostic || diagnostic::PASSED.load(std::sync::atomic::Ordering::Acquire),
        "Проверка интерфейса не завершилась"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monitor_commands_do_not_require_a_foreground_game_window() {
        let mut cfg = Settings { source: "m:65537".into(), global: false, ..Settings::default() };
        assert!(capture_globally(&cfg));
        cfg.source = "w:123".into();
        assert!(!capture_globally(&cfg));
        cfg.global = true;
        assert!(capture_globally(&cfg));
        cfg.source.clear();
        assert!(!capture_globally(&cfg));
    }
}
