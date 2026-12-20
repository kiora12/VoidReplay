mod check;
use super::*;
use crate::{native as win, storage as files};
use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    cell::{Cell, OnceCell},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Command,
    sync::{Arc, RwLock},
    time::Instant,
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopProxy},
    platform::windows::{MonitorHandleExtWindows, WindowBuilderExtWindows, WindowExtWindows},
    window::{Fullscreen, Theme, Window, WindowBuilder},
};
use wry::{
    WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    http::{Request, Response},
};

type Library = Arc<RwLock<Vec<PathBuf>>>;
fn id(p: &Path) -> &str {
    p.file_stem().and_then(|n| n.to_str()).unwrap_or_default()
}
fn serve(req: Request<Vec<u8>>, files: &Library) -> Result<Response<Cow<'static, [u8]>>> {
    let key = req.uri().path().trim_start_matches('/');
    let path = files
        .read()
        .ok()
        .and_then(|v| v.iter().find(|p| id(p) == key).cloned())
        .context("unknown clip")?;
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let range = req
        .headers()
        .get("range")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("bytes="))
        .and_then(|x| x.split_once('-'));
    let (a, b) = range.unwrap_or(("0", ""));
    let start = a.parse::<u64>().unwrap_or_default();
    if start >= len {
        return Ok(Response::builder()
            .status(416)
            .header("Content-Range", format!("bytes */{len}"))
            .body(Cow::Owned(Vec::new()))?);
    }
    let end = b
        .parse::<u64>()
        .unwrap_or(len - 1)
        .min(len - 1)
        .min(start + 2 * 1024 * 1024 - 1);
    ensure!(end >= start, "bad range");
    let mut resp = Response::builder()
        .header("Content-Type", "video/mp4")
        .header("Accept-Ranges", "bytes")
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "no-store");
    if range.is_some() || end + 1 < len {
        resp = resp
            .status(206)
            .header("Content-Range", format!("bytes {start}-{end}/{len}"));
    }
    let mut buf = Vec::new();
    if req.method() != "HEAD" {
        f.seek(SeekFrom::Start(start))?;
        f.take(end - start + 1).read_to_end(&mut buf)?;
    }
    Ok(resp
        .header("Content-Length", end - start + 1)
        .body(Cow::Owned(buf))?)
}
fn parse_key(k: &str) -> Result<u32> {
    let mut bits = 0;
    let mut vk = 0;
    for key in k.split('+') {
        match key {
            "Ctrl" => bits |= 2,
            "Alt" => bits |= 1,
            "Shift" => bits |= 4,
            _ => {
                ensure!(vk == 0, "Неверное сочетание клавиш");
                vk = match key {
                    "PgDn" => 34,
                    "PgUp" => 33,
                    "Home" => 36,
                    "End" => 35,
                    "Left" => 37,
                    "Up" => 38,
                    "Right" => 39,
                    "Down" => 40,
                    "Space" => 32,
                    "Backspace" => 8,
                    "Delete" => 46,
                    "Insert" => 45,
                    "Pause" => 19,
                    x if x.len() == 1 && x.as_bytes()[0].is_ascii_alphanumeric() => {
                        x.as_bytes()[0].to_ascii_uppercase() as u32
                    }
                    x if x.starts_with('F') => {
                        let n = x[1..].parse::<u32>()?;
                        ensure!(
                            (1..=24).contains(&n) && n != 12,
                            "F12 зарезервирована Windows"
                        );
                        111 + n
                    }
                    _ => bail!("Недоступная клавиша {key}"),
                };
            }
        }
    }
    ensure!(vk != 0, "Выберите клавишу");
    Ok((bits << 16) | vk)
}
// Commands 6..9 retain their existing tray IDs. Slot 5 is unassigned.
fn desktop_command(index: usize) -> Option<&'static str> {
    match index {
        0 => Some("clip"),
        1 => Some("record"),
        2 => Some("pause"),
        3 => Some("mark"),
        4 => Some("toggle"),
        6 => Some("show-panel"),
        7 => Some("quit"),
        8 => Some("replay"),
        9 => Some("restart-panel"),
        _ => None,
    }
}
fn bind(s: &Settings, game: usize, edit: bool, test: bool) -> Result<()> {
    let mut keys = [0; 5];
    for (i, k) in s.keys.iter().enumerate() {
        keys[i] = parse_key(k)?;
        ensure!(!keys[..i].contains(&keys[i]), "Клавиша {k} уже назначена")
    }
    // SAFETY: always five u32, copied synchronously by the main thread.
    let f = unsafe {
        win::vr_bind(
            keys.as_ptr(),
            game,
            (s.global && !s.source.is_empty()) as i32,
            edit as i32,
            test as i32,
        )
    };
    ensure!(
        f == 0,
        "Не получается зарегистрировать {}. Выберите другую клавишу",
        s.keys[f.trailing_zeros().min(4) as usize]
    );
    Ok(())
}
fn config() -> PathBuf {
    data().join("settings.json")
}
fn save(s: &Settings) -> Result<()> {
    fs::create_dir_all(data())?;
    let bytes = serde_json::to_vec_pretty(s)?;
    let tmp = config().with_extension(format!("{}.{}.tmp", std::process::id(), win::now()));
    let mut file = File::create_new(&tmp)?;
    let written = file.write_all(&bytes);
    drop(file);
    if let Err(e) = written.and_then(|_| fs::rename(&tmp, config())) {
        let _ = fs::remove_file(tmp);
        return Err(e.into());
    }
    Ok(())
}
// Tray messages, WebView IPC and WM_TIMER are owned by child HWNDs.
// They need not produce a Tao window event. Always wake the Tao loop
// explicitly, coalescing bursts while a modal window is processing input.
thread_local! {
    static PROXY: OnceCell<EventLoopProxy<()>> = const { OnceCell::new() };
    static QUEUED: Cell<bool> = const { Cell::new(false) };
}
extern "C" fn wake() {
    PROXY.with(|slot| {
        if let Some(proxy) = slot.get()
            && !QUEUED.replace(true)
            && proxy.send_event(()).is_err()
        {
            QUEUED.set(false);
        }
    })
}

// At most one scan per resource and one pending refresh. Never wait for disk,
// DWM or an audio driver while dispatching clicks.
struct Scan<I, O> {
    input: Sender<I>,
    output: Receiver<O>,
    busy: bool,
    next: Option<I>,
}
impl<I: Send + 'static, O: Send + 'static> Scan<I, O> {
    fn new(read: impl Fn(I) -> O + Send + 'static) -> Self {
        let (input, rx) = crossbeam_channel::bounded(1);
        let (tx, output) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            for arg in rx {
                if tx.send(read(arg)).is_err() {
                    break;
                }
            }
        });
        Self {
            input,
            output,
            busy: false,
            next: None,
        }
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
    clips: Vec<Value>,
    paths: Vec<PathBuf>,
    partials: Vec<PathBuf>,
}

unsafe extern "C" {
    fn vr_set_root(hwnd: usize);
    fn vr_overlay_affinity(hwnd: usize, share: i32) -> u32;
    fn vr_request_overlay_filter() -> i32;
    fn vr_restore_focus();
    fn vr_test_notice() -> i32;
}

// The native singleton mutex is acquired before creating Tao and the tray.
// This guard also covers failed window construction and early startup returns.
struct DesktopGuard;
impl Drop for DesktopGuard {
    fn drop(&mut self) {
        // SAFETY: created and dropped on the event-loop thread, native teardown
        // accepts incomplete initialization and clears the wake callback first.
        unsafe { win::vr_desktop_end() }
    }
}

struct Surface {
    // Drop the child controller before the window that owns it.
    view: WebView,
    window: Window,
}
struct Hosts {
    panel: Surface,
    overlay: Surface,
}
impl Hosts {
    fn active(&self, overlay: bool) -> (&Window, &WebView) {
        let surface = if overlay { &self.overlay } else { &self.panel };
        (&surface.window, &surface.view)
    }
}

type Ipc = (bool, Value, i64);
fn make_surface(
    events: &EventLoop<()>,
    context: &mut WebContext,
    media: Library,
    tx: Sender<Ipc>,
    diagnostic: bool,
    overlay: bool,
) -> Result<Surface> {
    let title = match (diagnostic, overlay) {
        (true, true) => "VOID Overlay test",
        (true, false) => "VOID UI test",
        (false, true) => "VOID · Оверлей",
        (false, false) => "VOID//REPLAY",
    };
    let mut builder = WindowBuilder::new()
        .with_visible(false)
        .with_no_redirection_bitmap(true)
        .with_title(title)
        .with_transparent(true)
        .with_theme(Some(Theme::Dark));
    builder = if overlay {
        builder
            .with_decorations(false)
            .with_skip_taskbar(true)
            .with_undecorated_shadow(false)
            .with_resizable(false)
    } else {
        builder
            .with_inner_size(LogicalSize::new(960, 690))
            .with_min_inner_size(LogicalSize::new(800, 520))
    };
    let window = builder.build(events)?;
    let view=WebViewBuilder::new_with_web_context(context)
        .with_transparent(true).with_devtools(false)
        .with_https_scheme(true)
        .with_custom_protocol("clip".into(),move|_,req|serve(req,&media).unwrap_or_else(|_|Response::builder().status(404).body(Cow::Owned(Vec::new())).unwrap()))
        .with_html(html(overlay))
        .with_initialization_script("window.addEventListener('keydown',e=>{if(e.key==='Escape'&&!e.defaultPrevented&&!document.querySelector('dialog[open]')&&!document.fullscreenElement){window.ipc.postMessage(JSON.stringify({cmd:'hide'}))}})")
        .with_navigation_handler(|s|s=="about:blank"||s.starts_with("data:text/html"))
        .with_ipc_handler(move|req|{
            if req.body().len()<32768 && let Ok(v)=serde_json::from_str::<Value>(req.body())
                && tx.try_send((overlay,v,win::now())).is_ok(){wake();}
        })
        .build(&window)?;
    view.set_visible(false)?;
    Ok(Surface { view, window })
}

struct App {
    settings: Settings,
    live: Option<Settings>,
    capture_monitor: bool,
    filter_request: i32,
    share_overlay_active: bool,
    sources: Vec<Source>,
    mics: Vec<Value>,
    clips: Vec<Value>,
    files: Library,
    partials: Vec<PathBuf>,
    session: Option<Session>,
    st: Status,
    message: String,
    message_id: u64,
    notice_target: Option<(usize, bool)>,
    editing: bool,
    tx: Option<Sender<Result<String>>>,
    results: Receiver<Result<String>>,
    budget: Budget,
    auto_seen: u32,
    auto_path: String,
    scan: Instant,
    paint: Instant,
    trim_worker: std::sync::Weak<()>,
    recovery_worker: std::sync::Weak<()>,
    overlay: bool,
    visible: bool,
    diagnostic: bool,
    windows: Scan<(), Vec<Source>>,
    inputs: Scan<(), Vec<Value>>,
    library: Scan<String, Catalog>,
    disk: Scan<String, (String, Option<u64>)>,
    free: Option<u64>,
    last_free: Instant,
    probe: Option<(i64, Instant, bool)>,
}
impl App {
    fn init(files: Library, test_dir: Option<&Path>) -> Self {
        let mut settings: Settings = if let Some(dir) = test_dir {
            Settings {
                dir: dir.to_string_lossy().to_string(),
                ..Default::default()
            }
        } else {
            match fs::read(config())
                .ok()
                .map(|bytes| Settings::from_profile(&bytes))
            {
                Some(Ok((cfg, changed))) => {
                    // Only rewrite a successfully decoded legacy profile. Keep the
                    // user's other choices intact, including the approved app path.
                    if changed && let Err(e) = save(&cfg) {
                        log(&format!("Не удалось обновить настройки: {e:#}"));
                    }
                    cfg
                }
                Some(Err(e)) => {
                    log(&format!("Не удалось прочитать настройки: {e:#}"));
                    Settings::default()
                }
                None => Settings::default(),
            }
        };
        // PID and handle values are session-local. Do not select unrelated windows on restart.
        settings.source.clear();
        settings.chat = 0;
        let auto_path = settings
            .other
            .remove("approvedAppPath")
            .and_then(|x| x.as_str().map(String::from))
            .unwrap_or_default();
        let (tx, results) = crossbeam_channel::bounded(64);
        let mut a = Self {
            settings,
            live: None,
            capture_monitor: false,
            filter_request: 0,
            share_overlay_active: false,
            sources: vec![],
            mics: vec![],
            clips: vec![],
            files,
            partials: vec![],
            session: None,
            st: Default::default(),
            message: String::new(),
            message_id: 0,
            notice_target: None,
            editing: false,
            tx: Some(tx),
            results,
            budget: Budget::default(),
            auto_seen: 0,
            auto_path,
            scan: Instant::now() - Duration::from_secs(3),
            paint: Instant::now(),
            trim_worker: Default::default(),
            recovery_worker: Default::default(),
            overlay: false,
            visible: false,
            diagnostic: test_dir.is_some(),
            windows: Scan::new(|()| win::sources()),
            inputs: Scan::new(|()| win::mics()),
            library: Scan::new(|dir: String| {
                let (clips, paths, partials) = files::gallery(Path::new(&dir));
                Catalog {
                    dir,
                    clips,
                    paths,
                    partials,
                }
            }),
            disk: Scan::new(|dir: String| {
                let free = win::free_space(Path::new(&dir));
                (dir, free)
            }),
            free: None,
            last_free: Instant::now(),
            probe: None,
        };
        a.refresh();
        a
    }
    fn request_filter(&mut self) {
        if self.capture_monitor
            && self.overlay
            && self.visible
            && self.probe.is_none()
            && self.filter_request == 0
        {
            // SAFETY: this UI thread is the sole writer to the native request counter.
            self.filter_request = unsafe { vr_request_overlay_filter() };
        }
    }
    fn apply_sharing(&mut self, hosts: &Hosts, requested: bool) -> Result<()> {
        let filtered = self.filter_request > 0 && self.st.overlay_filter == self.filter_request;
        let share = can_share_overlay(requested, self.capture_monitor, filtered);
        // SAFETY: the two windows outlive this UI callback. Only VOID's overlay
        // may be made visible to external capture, never the main panel.
        let error =
            unsafe { vr_overlay_affinity(hosts.overlay.window.hwnd() as usize, i32::from(share)) };
        ensure!(
            error == 0,
            "Windows не смогла изменить видимость оверлея для захвата (код {error})"
        );
        self.share_overlay_active = share;
        if self.diagnostic {
            log(&format!(
                "Overlay sharing: requested={requested} monitor={} filtered={} active={share}",
                self.capture_monitor, filtered
            ));
        }
        Ok(())
    }
    fn persist(&self) -> Result<()> {
        let mut config = self.settings.clone();
        config
            .other
            .insert("approvedAppPath".into(), json!(&self.auto_path));
        if self.diagnostic {
            Ok(())
        } else {
            save(&config)
        }
    }
    fn show_notice(&self, line: &str, preview: bool) -> bool {
        let (target, monitor) = if preview {
            (0, false)
        } else {
            self.notice_target
                .or_else(|| {
                    self.sources
                        .iter()
                        .find(|src| src.id == self.settings.source)
                        .map(|src| (src.hwnd, src.monitor))
                })
                .unwrap_or_default()
        };
        let text = win::wide(line);
        // SAFETY: this is the owner thread. The UTF-16 buffer lives through
        // the synchronous copy and the target is only an identifier.
        let shown = unsafe {
            win::vr_notice_target(target, i32::from(monitor));
            win::vr_notice(text.as_ptr()) == 1
        };
        if self.diagnostic || !shown {
            log(&format!("Native notice shown={shown}: {line}"));
        }
        shown
    }
    fn say(&mut self, text: impl Into<String>, w: &Window) {
        let line = text.into();
        self.message.clear();
        // One topmost popup, updated in place. A save result must replace
        // progress immediately even when VOID has focus or is in the tray.
        if self.settings.notifications && self.show_notice(&line, false) {
            return;
        }
        // Keep inline feedback in the visible UI when popups are disabled or
        // Windows could not display them. Do not replay old events on reopen.
        if self.visible && w.is_visible() && !w.is_minimized() {
            self.message_id = self.message_id.wrapping_add(1);
            self.message = line;
            self.paint = Instant::now() - Duration::from_secs(2);
        }
    }
    fn preview_notice(&self) -> Result<()> {
        ensure!(
            self.settings.notifications,
            "Сначала включите уведомления поверх окон"
        );
        ensure!(
            self.show_notice("Уведомления включены", true),
            "Не удалось показать уведомление поверх окон"
        );
        Ok(())
    }
    fn disk_space(&mut self) {
        self.last_free = Instant::now();
        self.disk.request(self.settings.dir.clone());
    }
    fn gallery(&mut self) {
        self.library.request(self.settings.dir.clone());
        self.disk_space();
    }
    fn refresh(&mut self) {
        self.windows.request(());
        self.inputs.request(());
        self.gallery();
    }
    fn poll_scans(&mut self) -> bool {
        let mut changed = false;
        if let Some(inputs) = self.inputs.result() {
            self.mics = inputs;
            changed = true;
        }
        if let Some(c) = self.library.result()
            && c.dir == self.settings.dir
        {
            self.clips = c.clips;
            self.partials = c.partials;
            if let Ok(mut list) = self.files.write() {
                *list = c.paths
            }
            changed = true;
        }
        if let Some((dir, free)) = self.disk.result()
            && dir == self.settings.dir
        {
            self.free = free;
            changed = true;
        }
        changed
    }
    fn reset_input(&mut self, view: &WebView) {
        let _=view.evaluate_script("document.querySelectorAll('video').forEach(x=>x.pause());document.querySelectorAll('dialog[open]').forEach(x=>x.close());if(document.fullscreenElement)document.exitFullscreen().catch(()=>{});");
        if self.editing {
            self.editing = false;
            let _ = self.shortcuts(false);
        }
    }
    fn hide(&mut self, hosts: &Hosts) {
        let (w, view) = hosts.active(self.overlay);
        self.reset_input(view);
        if self.overlay {
            // SAFETY: only restore the saved foreground on this UI thread.
            unsafe { vr_restore_focus() }
        }
        let _ = view.set_visible(false);
        w.set_visible(false);
        self.visible = false;
        self.probe = None;
        self.message.clear();
        self.overlay = false;
        // SAFETY: the panel lives at least as long as hosts, even in the tray.
        unsafe { vr_set_root(hosts.panel.window.hwnd() as usize) }
    }
    fn show(&mut self, hosts: &Hosts, overlay: bool) {
        let (w, view) = hosts.active(overlay);
        let (other, other_view) = hosts.active(!overlay);
        // A delayed acknowledgement for a previous opening cannot unprotect
        // this one. Force WDA before showing the window again.
        self.filter_request = 0;
        if overlay && let Err(e) = self.apply_sharing(hosts, self.settings.share_overlay) {
            self.say(e.to_string(), hosts.active(self.overlay).0);
            return;
        }
        // Keep the game HWND for focus restoration before hiding the panel.
        // SAFETY: both roots are our own top-level Tao windows and are alive.
        unsafe { vr_set_root(w.hwnd() as usize) };
        if other.is_visible() || self.overlay != overlay {
            self.reset_input(other_view);
            let _ = other_view.set_visible(false);
            other.set_visible(false);
            self.message.clear();
        }
        if overlay {
            let target = &self.live.as_ref().unwrap_or(&self.settings).source;
            let (hwnd, monitor) = self
                .sources
                .iter()
                .find(|x| x.id == *target)
                .map_or((0, 0), |s| (s.hwnd, i32::from(s.monitor)));
            // SAFETY: the native function treats these as handle identifiers.
            let id = unsafe { win::vr_monitor(hwnd, monitor) };
            let monitor = w.available_monitors().find(|m| m.hmonitor() == id);
            w.set_always_on_top(true);
            w.set_fullscreen(Some(Fullscreen::Borderless(monitor)));
        }
        if w.is_minimized() {
            w.set_minimized(false);
        }
        self.overlay = overlay;
        self.visible = true;
        self.probe = Some((win::now(), Instant::now(), false));
        self.paint = Instant::now() - Duration::from_secs(2);
        w.set_visible(true);
        let _ = view.set_visible(true);
        // SAFETY: release capture only for controls on this UI thread.
        unsafe {
            win::vr_activate();
        }
        if win::foreground() {
            let _ = view.focus();
        }
        self.refresh();
    }
    fn sync_visibility(&mut self, hosts: &Hosts) {
        let (w, view) = hosts.active(self.overlay);
        if self.visible && w.is_minimized() && !self.diagnostic {
            self.hide(hosts);
            return;
        }
        let visible = w.is_visible() && !w.is_minimized();
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let _ = view.set_visible(visible);
        if visible {
            self.probe = Some((win::now(), Instant::now(), false));
            self.paint = Instant::now() - Duration::from_secs(2);
        } else {
            self.probe = None;
            self.reset_input(view);
        }
    }
    fn restart_panel(&mut self, view: &WebView) -> Result<()> {
        self.editing = false;
        let _ = self.shortcuts(false);
        view.load_html(&html(self.overlay))?;
        self.probe = Some((win::now(), Instant::now(), true));
        self.paint = Instant::now() - Duration::from_secs(2);
        Ok(())
    }
    fn game(&self) -> usize {
        let id = &self.live.as_ref().unwrap_or(&self.settings).source;
        self.sources
            .iter()
            .find(|s| !s.monitor && s.id == *id)
            .map_or(0, |s| s.hwnd)
    }
    fn shortcuts(&self, test: bool) -> Result<()> {
        bind(&self.settings, self.game(), self.editing, test)
    }
    fn start(&mut self, hosts: &Hosts, cmd: &str, t: i64) -> Result<()> {
        if let Some(s) = self.session.as_ref() {
            ensure!(s.send(cmd, t), "Команда не отправлена. Повторите ещё раз");
            return Ok(());
        }
        ensure!(
            matches!(cmd, "record" | "replay"),
            "Сначала включите запись или повтор"
        );
        let mut target = win::sources()
            .into_iter()
            .find(|x| x.id == self.settings.source)
            .context("Выберите доступное окно игры")?;
        self.settings.validate(&target)?;
        fs::create_dir_all(&self.settings.dir).context("Не удалось открыть папку записей")?;
        // Close the capture gap BEFORE creating a monitor session. Do not rely
        // on the selected source after startup: users may change it mid-session.
        if target.monitor {
            self.apply_sharing(hosts, false)
                .context("Не удалось скрыть оверлей перед захватом монитора")?;
            target.exclude_overlay = hosts.overlay.window.hwnd() as usize;
        }
        self.notice_target = Some((target.hwnd, target.monitor));
        self.capture_monitor = target.monitor;
        self.filter_request = 0;
        self.st.overlay_filter = 0;
        self.live = Some(self.settings.clone());
        self.st.active = true;
        self.st.replay = cmd == "replay";
        self.st.recording = cmd == "record";
        self.session = Some(Session::start(
            self.settings.clone(),
            target,
            cmd.into(),
            self.tx.as_ref().unwrap().clone(),
            self.budget.clone(),
        ));
        self.request_filter();
        Ok(())
    }
    fn change(&mut self, hosts: &Hosts, mut cfg: Settings) -> Result<()> {
        cfg.dir = self.settings.dir.clone();
        cfg.other.remove("approvedAppPath");
        if cfg.keys != self.settings.keys {
            bind(&cfg, self.game(), false, true)?;
        }
        if cfg.auto && (!self.settings.auto || self.settings.source != cfg.source) {
            let item = self
                .sources
                .iter()
                .find(|s| s.id == cfg.source && !s.monitor && !s.path.is_empty())
                .context("Для автозаписи нужно выбрать окно игры с доступным путём")?;
            self.auto_path = item.path.clone();
            self.auto_seen = item.pid;
            cfg.auto_exe = item.exe.clone();
        } else if !cfg.auto {
            self.auto_path.clear();
            self.auto_seen = 0;
            cfg.auto_exe.clear()
        }
        let update_keys = cfg.keys != self.settings.keys
            || cfg.global != self.settings.global
            || cfg.source != self.settings.source;
        if cfg.share_overlay != self.settings.share_overlay {
            self.apply_sharing(hosts, cfg.share_overlay)?;
        }
        let toggle_notifications = cfg.notifications != self.settings.notifications;
        self.settings = cfg;
        if toggle_notifications {
            self.message.clear();
            if self.settings.notifications {
                let _ = self.show_notice("Уведомления включены", true);
            } else {
                // SAFETY: a null pointer dismisses the notification on the UI thread.
                unsafe {
                    win::vr_notice(std::ptr::null());
                }
            }
        }
        self.persist()?;
        if update_keys {
            self.shortcuts(false)?;
        }
        Ok(())
    }
    fn action(&mut self, hosts: &Hosts, v: Value, t: i64) -> Result<bool> {
        let (w, _) = hosts.active(self.overlay);
        let cmd = v["cmd"].as_str().unwrap_or("");
        match cmd {
            "refresh" => {
                self.refresh();
            }
            "settings" => self.change(
                hosts,
                serde_json::from_value(v["settings"].clone()).context("Проверьте параметры")?,
            )?,
            "editing" => {
                self.editing = v["value"] == true;
                self.shortcuts(false)?;
            }
            "folder" => {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title("Папка записей VOID")
                    .set_directory(&self.settings.dir)
                    .pick_folder()
                {
                    self.settings.dir = dir.to_string_lossy().to_string();
                    self.persist()?;
                    self.clips.clear();
                    self.partials.clear();
                    self.free = None;
                    if let Ok(mut list) = self.files.write() {
                        list.clear();
                    }
                    self.gallery()
                }
            }
            "test-notice" => self.preview_notice()?,
            "replay" | "record" | "pause" | "clip" | "mark" => self.start(hosts, cmd, t)?,
            "open" => {
                fs::create_dir_all(&self.settings.dir)?;
                Command::new("explorer.exe")
                    .arg(&self.settings.dir)
                    .spawn()?;
            }
            "play" | "show" | "trim" => {
                let file = self
                    .files
                    .read()
                    .ok()
                    .and_then(|list| list.iter().find(|f| v["id"] == id(f)).cloned())
                    .context("Файл не найден")?;
                if cmd == "trim" {
                    ensure!(
                        self.trim_worker.upgrade().is_none(),
                        "Дождитесь сохранения предыдущей копии"
                    );
                    let a = v["start"].as_f64().context("Укажите начало")?;
                    let b = v["end"].as_f64().context("Укажите конец")?;
                    let tx = self.tx.as_ref().unwrap().clone();
                    let slot = Arc::new(());
                    self.trim_worker = Arc::downgrade(&slot);
                    std::thread::Builder::new()
                        .name("VOID trim".into())
                        .spawn(move || {
                            let _slot = slot;
                            let _ = tx.send(files::remux(&file, Some((a, b))));
                        })?;
                    self.say("Сохраняю копию", w);
                } else {
                    let mut exe = Command::new("explorer.exe");
                    if cmd == "show" {
                        exe.arg("/select,");
                    }
                    exe.arg(file).spawn()?;
                }
            }
            "recover" => {
                ensure!(!self.st.active, "Для восстановления остановите захват");
                ensure!(
                    self.recovery_worker.upgrade().is_none(),
                    "Восстановление уже запущено"
                );
                let slot = Arc::new(());
                self.recovery_worker = Arc::downgrade(&slot);
                let list = self.partials.clone();
                let tx = self.tx.as_ref().unwrap().clone();
                std::thread::Builder::new()
                    .name("VOID recovery".into())
                    .spawn(move || {
                        let _slot = slot;
                        for f in list {
                            let _ = tx.send(files::remux(&f, None));
                        }
                        let _ = tx.send(Ok("Восстановление завершено".to_string()));
                    })?;
            }
            "toggle" if self.overlay && self.visible => self.hide(hosts),
            "toggle" | "overlay" => self.show(hosts, true),
            "show-panel" => self.show(hosts, false),
            "hide" => self.hide(hosts),
            "restart-panel" => {
                self.show(hosts, false);
                self.restart_panel(&hosts.panel.view)?;
            }
            "painted" => {
                if self.probe.is_some_and(|(id, _, _)| v["id"] == id) {
                    self.probe = None;
                    self.request_filter();
                }
            }
            "quit" => return Ok(true),
            _ => (),
        }
        Ok(false)
    }
    fn tick(&mut self, hosts: &Hosts) -> bool {
        self.sync_visibility(hosts);
        let (w, view) = hosts.active(self.overlay);
        let mut dirty = self.poll_scans();
        if self.visible && self.last_free.elapsed() >= Duration::from_secs(8) {
            self.disk_space();
        }
        if let Some((_, since, retried)) = self.probe
            && since.elapsed() > Duration::from_secs(3)
        {
            self.probe = None;
            if !retried {
                log("Панель не подтвердила отрисовку, перезапускаю интерфейс");
                if let Err(e) = self.restart_panel(view) {
                    if self.overlay {
                        self.hide(hosts);
                    }
                    self.say(e.to_string(), w);
                }
            } else {
                log("Нет ответа WebView2 после перезапуска панели");
                if self.overlay {
                    self.hide(hosts);
                }
                self.say(
                    "Панель не отвечает. В трее выберите «Перезапустить панель»",
                    w,
                );
            }
        }
        let updates = self
            .session
            .as_ref()
            .map(|s| s.rx.try_iter().collect::<Vec<_>>())
            .unwrap_or_default();
        for update in updates {
            match update {
                Update::State(st) => {
                    let changed = self.st.overlay_filter != st.overlay_filter;
                    self.st = st;
                    if self.capture_monitor && changed {
                        if let Err(e) = self.apply_sharing(hosts, self.settings.share_overlay) {
                            self.say(e.to_string(), w);
                        }
                        dirty = true;
                    }
                }
                Update::Info(m) => {
                    self.say(m, w);
                    dirty = true
                }
                Update::Done => {
                    self.session = None;
                    self.live = None;
                    self.st = Status::default();
                    self.filter_request = 0;
                    if std::mem::take(&mut self.capture_monitor)
                        && let Err(e) = self.apply_sharing(hosts, self.settings.share_overlay)
                    {
                        self.say(e.to_string(), w);
                    }
                    self.gallery();
                    dirty = true;
                    let _ = self.shortcuts(false);
                }
            }
        }
        // Drain progress first. An export may have completed within the
        // same UI tick and its confirmation must be the last thing shown.
        while let Ok(r) = self.results.try_recv() {
            match r {
                Ok(text) => self.say(text, w),
                Err(e) => {
                    log(&format!("Ошибка сохранения {e:#}"));
                    self.say(format!("Ошибка сохранения · {e}"), w)
                }
            }
            self.gallery();
            dirty = true
        }
        if self.session.is_none() {
            self.notice_target = None;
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
            let old_game = self.game();
            self.sources = list;
            dirty = true;
            if self.game() != old_game {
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
                                w,
                            );
                            return false;
                        }
                        self.settings.source = found.id.clone();
                        let _ = self.shortcuts(false);
                        if let Err(e) = self.start(hosts, "record", win::now()) {
                            self.say(e.to_string(), w)
                        }
                    }
                } else if self.auto_seen != 0 && !win::alive(self.auto_seen) {
                    self.auto_seen = 0;
                }
            }
        }
        // SAFETY: tray, hotkey queue and notifications belong to the current UI thread.
        unsafe {
            win::vr_tray(
                self.st.replay as i32 + 2 * self.st.recording as i32 + 4 * self.st.paused as i32,
            );
        }
        loop {
            let mut t = 0;
            let index = unsafe { win::vr_poll(&mut t) };
            if index == 16 {
                if !self.overlay || !self.visible {
                    self.show(hosts, true);
                    dirty = true;
                }
                continue;
            }
            if (10..15).contains(&index) {
                self.say(
                    format!(
                        "Сочетание {} занято. Измените его в разделе «Клавиши»",
                        self.settings.keys[(index - 10) as usize]
                    ),
                    w,
                );
                dirty = true;
                continue;
            }
            let Ok(command_index) = usize::try_from(index) else {
                break;
            };
            let Some(cmd) = desktop_command(command_index) else {
                continue;
            };
            match self.action(hosts, json!({"cmd":cmd}), t) {
                Ok(true) => return true,
                Err(e) => self.say(e.to_string(), w),
                _ => (),
            }
            dirty = true;
        }
        let (w, view) = hosts.active(self.overlay);
        if (dirty
            || self.paint.elapsed()
                >= Duration::from_millis(if self.st.active { 300 } else { 900 }))
            && w.is_visible()
            && !w.is_minimized()
        {
            self.paint = Instant::now();
            let mut state = serde_json::to_value(&self.st).unwrap();
            state["sources"] = json!(&self.sources);
            state["settings"] = json!(&self.settings);
            state["runningSettings"] = json!(&self.live);
            state["mics"] = json!(&self.mics);
            state["message"] = json!(&self.message);
            state["messageId"] = json!(self.message_id);
            state["freeBytes"] = json!(self.free);
            state["overlay"] = json!(self.overlay);
            state["captureMonitor"] = json!(self.capture_monitor);
            state["shareOverlayActive"] = json!(self.share_overlay_active);
            state["clips"] = json!(&self.clips);
            state["recoverable"] = json!(if self.st.active {
                0
            } else {
                self.partials.len()
            });
            let ack = if let Some((id, _, _)) = self.probe {
                format!(
                    "requestAnimationFrame(()=>{{if(document.visibilityState==='visible' && document.body.clientWidth>0)window.ipc.postMessage(JSON.stringify({{cmd:'painted',id:{id}}}))}});"
                )
            } else {
                String::new()
            };
            let _ = view.evaluate_script(&format!(
                "if(window.update){{window.update({state});{ack}}}"
            ));
        }
        false
    }
    fn shutdown(&mut self, w: &Window) {
        w.set_visible(false);
        if let Some(mut s) = self.session.take() {
            s.stop()
        }
        self.tx = None;
        while let Ok(r) = self.results.recv_timeout(Duration::from_secs(60)) {
            match r {
                Ok(m) => log(&m),
                Err(e) => log(&format!("Ошибка завершения: {e:#}")),
            }
        }
    }
}
fn can_share_overlay(requested: bool, monitor: bool, filtered: bool) -> bool {
    requested && (!monitor || filtered)
}
fn html(overlay: bool) -> String {
    let kind = if overlay { "overlay" } else { "panel" };
    include_str!("../ui/index.html")
        .replacen("<html ",&format!(r#"<html data-surface="{kind}" "#),1)
        .replace("<link rel=\"stylesheet\" href=\"style.css\">",&format!("<style>{}</style>",include_str!("../ui/style.css")))
        .replace("<script src=\"app.js\"></script>",&format!("<script>{}</script>",include_str!("../ui/app.js")))
        .replace("<head>",r#"<head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; media-src https://clip.localhost; img-src data: blob:; font-src data:">"#)
}
pub fn launch() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let check = args.len() == 2 && args[0] == "--check-ui";
    let tray_check = args.len() == 2 && args[0] == "--check-tray";
    let overlay_check = args.len() == 2 && args[0] == "--check-overlay";
    let live_check = args.len() == 3 && args[0] == "--check-live";
    let standalone = args.len() == 2 && args[0] == "--check-standalone";
    let diagnostic = check || tray_check || overlay_check || live_check || standalone;
    let test_dir = if diagnostic {
        let path = PathBuf::from(&args[1]).canonicalize()?;
        ensure!(path.is_dir(), "Нужна отдельная папка теста");
        let _ = TEST_DATA.set(path.join(".void-test"));
        Some(path)
    } else {
        None
    };
    // SAFETY: diagnostics use their own profile and register no icon or hotkeys.
    // Only --check-live can record, restricted to the test fixture below.
    let open_overlay = args.first().is_some_and(|s| s == "--overlay");
    if !diagnostic && unsafe { win::vr_single(i32::from(open_overlay)) } == 0 {
        return Ok(());
    }
    let mut desktop = Some(DesktopGuard);
    let events = EventLoop::new();
    PROXY.with(|slot| {
        let _ = slot.set(events.create_proxy());
    });
    let dir = data().join("WebView");
    fs::create_dir_all(&dir)?;
    let mut context = WebContext::new(Some(dir));
    let library = Library::default();
    let (tx, rx) = crossbeam_channel::bounded(96);
    let hosts = Hosts {
        panel: make_surface(
            &events,
            &mut context,
            library.clone(),
            tx.clone(),
            diagnostic,
            false,
        )?,
        overlay: make_surface(&events, &mut context, library.clone(), tx, diagnostic, true)?,
    };
    let window = &hosts.panel.window;
    if standalone {
        // Exercise the guard on incomplete startup, before the tray is configured.
        // SAFETY: all test hosts belong to this window/thread and create no icon.
        for _ in 0..12 {
            let guard = DesktopGuard;
            ensure!(
                unsafe { win::vr_desktop(window.hwnd() as usize, 1, wake) } != 0,
                "Повторная инициализация недоступна"
            );
            drop(guard);
            // SAFETY: repeated teardown is a supported no-op.
            unsafe { win::vr_desktop_end() };
        }
        log("Desktop teardown: OK (12 cycles)");
    }
    // SAFETY: tao keeps the HWND alive until after shutdown.
    ensure!(
        unsafe { win::vr_desktop(window.hwnd() as usize, diagnostic as i32, wake) } != 0,
        "Не удалось создать окно уведомлений VOID"
    );
    let mut app = App::init(library, test_dir.as_deref());
    if let Err(e) = app.apply_sharing(&hosts, app.settings.share_overlay) {
        app.say(e.to_string(), window);
    }
    if live_check {
        let src = fixture(args[2].to_string_lossy().parse::<u32>()?)?;
        app.settings.source = src.id;
        app.settings.before = 4;

        app.start(&hosts, "replay", win::now())?;
        // Exercise real window capture with external overlay visibility enabled.
        let mut cfg = app.settings.clone();
        cfg.share_overlay = true;
        app.change(&hosts, cfg)?;
        ensure!(
            app.share_overlay_active,
            "Оверлей недоступен для скриншотов при захвате окна"
        );
    }
    // Normal launches stay in the tray. Only user requests show the panel.
    if (diagnostic && !standalone) || args.first().is_some_and(|s| s == "--panel") {
        app.show(&hosts, false);
    } else if open_overlay {
        app.show(&hosts, true);
    }
    let mut tray = (tray_check || live_check).then(check::Tray::new);
    let mut overlay = overlay_check.then(check::Overlay::new);
    let mut failed = false;
    wake();
    if let Err(e) = app.shortcuts(false) {
        app.say(e.to_string(), window)
    }
    let mut quit = false;
    let launched = Instant::now();
    let mut checked = false;
    let mut solo = standalone.then(check::Standalone::new);
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id==hosts.active(app.overlay).0.id() => app.hide(&hosts),
            Event::UserEvent(()) => {
                QUEUED.set(false);
                if check&&!checked&&launched.elapsed()>Duration::from_secs(3){
                    checked=true;
                    let url=serde_json::to_string(&app.clips.first().map(|x|&x["url"])).unwrap();
                    let _=hosts.panel.view.evaluate_script(&format!(r#"
                        (()=>{{
                         const report=x=>window.ipc.postMessage(JSON.stringify({{cmd:'checked',result:x}}));
                         if(typeof window.update!=='function')return report('no update');
                         if(!document.getElementById('source')?.options.length)return report('no sources');
                         const v=document.createElement('video');v.muted=true;
                         v.onloadedmetadata=()=>v.currentTime=v.duration/2;
                         v.onseeked=()=>report('ready '+v.videoWidth+'x'+v.videoHeight+' at '+v.currentTime);
                         v.onerror=()=>report('media error '+v.error?.message);
                         document.body.append(v);v.src={url};
                        }})()"#));
                }
                if check&&launched.elapsed()>Duration::from_secs(13){log("WebView check: timeout");failed=true;quit=true;}
                for (from_overlay,v,t) in rx.try_iter().take(96) {
                    // Ignore late events from a window that was just hidden.
                    if from_overlay!=app.overlay || !app.visible {continue;}
                    if standalone && from_overlay && v["cmd"]=="settings" {
                        if let Some(share)=v["settings"]["shareOverlay"].as_bool() {
                            let mut cfg=app.settings.clone();
                            cfg.share_overlay=share;
                            if let Err(e)=app.change(&hosts,cfg) {
                                log(&format!("Share toggle failed: {e:#}"));
                                failed=true;
                                quit=true;
                                break;
                            }
                            app.paint=Instant::now()-Duration::from_secs(2);
                        }
                        continue;
                    }
                    if let Some(test)=tray.as_mut(){test.ipc(&v);}
                    if check && v["cmd"]=="checked"{
                        log(&format!("WebView check: {}",v["result"]));
                        failed = !v["result"].as_str().is_some_and(|x|x.starts_with("ready "));
                        quit=true;
                        break;
                    }
                    if let Some(test)=overlay.as_mut(){
                        test.ipc(&v);
                        if v["cmd"]=="settings" {
                            if let Some(layout)=v["settings"].get("overlayLayout"){
                                app.settings.other.insert("overlayLayout".into(),layout.clone());
                                app.paint=Instant::now()-Duration::from_secs(2);
                            }
                            continue;
                        }
                    }
                    let cmd=v["cmd"].as_str().unwrap_or("");
                    if diagnostic && !(matches!(cmd,"refresh"|"painted")
                        ||overlay.is_some() && matches!(cmd,"show-panel"|"hide"|"overlay")
                        ||live_check && cmd=="clip" && app.session.is_some()){continue;}
                    let repaint=v["cmd"]!="painted";
                    match app.action(&hosts, v, t) {
                        Ok(true) => {
                            quit = true;
                            break;
                        }
                        Err(e) => app.say(format!("{e:#}"), hosts.active(app.overlay).0),
                        _ => (),
                    }
                    if repaint {app.paint = Instant::now() - Duration::from_secs(2);}
                }
                if !quit {
                    quit = app.tick(&hosts)
                }
                if let Some(test)=solo.as_mut(){
                    match test.step(&hosts,&mut app){
                        Ok(false)=>(),
                        Ok(true)=>{log("Standalone overlay: OK (5 cycles)"); quit=true;}
                        Err(e)=>{log(&format!("Standalone overlay: {e:#}"));failed=true;quit=true;}
                    }
                }
                if let Some(test)=tray.as_mut(){
                    match test.step(&hosts,&mut app){
                        Ok(false)=>(),
                        Ok(true)=>{
                            log("Tray check: OK");
                            if live_check {
                                tray=None;
                                overlay=Some(check::Overlay::live());
                            }else{quit=true;}
                        }
                        Err(e)=>{log(&format!("Tray check: {e:#}"));failed=true;quit=true;}
                    }
                }
                if let Some(test)=overlay.as_mut(){
                    match test.step(&hosts,&mut app){
                        Ok(false)=>(),
                        Ok(true)=>{log("Overlay check: OK");quit=true;}
                        Err(e)=>{log(&format!("Overlay check: {e:#}"));failed=true;quit=true;}
                    }
                }
            }
            Event::LoopDestroyed => {
                app.shutdown(hosts.active(app.overlay).0);
                // Tao may exit without unwinding the main stack.
                drop(desktop.take());
            },
            _ => (),
        }
        if quit {
            *flow = ControlFlow::ExitWithCode(i32::from(failed));
        }
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn overlay_sharing_requires_a_clean_video_source() {
        use super::*;
        for (monitor, filtered) in [(false, false), (true, false), (true, true), (false, true)] {
            assert!(!can_share_overlay(false, monitor, filtered));
        }
        assert!(can_share_overlay(true, false, false));
        assert!(!can_share_overlay(true, true, false));
        assert!(can_share_overlay(true, true, true));
    }
    #[test]
    fn overlay_sharing_opt_in_survives_restart() {
        use super::*;
        let mut prefs: Settings =
            serde_json::from_value(json!({"overlayLayout":{"clips":{"hidden":true}}})).unwrap();
        assert!(!prefs.share_overlay);
        prefs.share_overlay = true;
        let stored = serde_json::to_value(&prefs).unwrap();
        assert_eq!(stored["shareOverlay"], true);
        assert!(stored.get("shareOverlayActive").is_none());
        let restored: Settings = serde_json::from_value(stored).unwrap();
        assert!(restored.share_overlay);
        assert_eq!(restored.other, prefs.other);
    }
    #[test]
    fn existing_settings_keep_p4_until_selected() {
        use super::*;
        let old: Settings = serde_json::from_value(
            json!({"mbps":20,"fps":60,"overlayLayout":{"audio":{"hidden":true}}}),
        )
        .unwrap();
        assert!(!old.fast_nvenc);
        assert_eq!(
            (old.width, old.height, old.fps, old.mbps),
            (1920, 1080, 60, 20)
        );
        let mut next = serde_json::to_value(&old).unwrap();
        next["fastNvenc"] = json!(true);
        next["mbps"] = json!(25);
        let new: Settings = serde_json::from_value(next).unwrap();
        assert!(new.fast_nvenc);
        assert_eq!(new.mbps, 25);
        assert_eq!(old.other, new.other);
        assert_eq!(old.keys, new.keys);
        assert_eq!(old.bitrates, new.bitrates);
        assert_eq!(old.before, new.before);
    }
    #[test]
    fn key_and_tray_commands_stay_aligned() {
        let commands = (0..10)
            .filter_map(super::desktop_command)
            .collect::<Vec<_>>();
        assert_eq!(
            commands,
            [
                "clip",
                "record",
                "pause",
                "mark",
                "toggle",
                "show-panel",
                "quit",
                "replay",
                "restart-panel"
            ]
        );
        assert_eq!(super::desktop_command(5), None);
        assert_eq!(super::desktop_command(10), None);
    }
    #[test]
    fn keys() {
        assert_eq!(super::parse_key("PgDn").unwrap(), 0x22);
        assert_eq!(super::parse_key("Shift+PgDn").unwrap(), 0x40022);
        assert!(super::parse_key("F12").is_err())
    }
}
