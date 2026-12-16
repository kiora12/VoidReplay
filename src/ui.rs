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
fn bind(s: &Settings, game: usize, edit: bool, test: bool) -> Result<()> {
    let mut keys = [0; 6];
    for (i, k) in s.keys.iter().enumerate() {
        keys[i] = parse_key(k)?;
        ensure!(!keys[..i].contains(&keys[i]), "Клавиша {k} уже назначена")
    }
    // SAFETY: always six u32, copied synchronously by the main thread.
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
        s.keys[f.trailing_zeros().min(5) as usize]
    );
    Ok(())
}
fn config() -> PathBuf {
    data().join("settings.json")
}
fn save(s: &Settings) -> Result<()> {
    fs::create_dir_all(data())?;
    let tmp = config().with_extension("new");
    fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    fs::rename(tmp, config())?;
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

struct App {
    settings: Settings,
    live: Option<Settings>,
    sources: Vec<Source>,
    mics: Vec<Value>,
    clips: Vec<Value>,
    files: Library,
    partials: Vec<PathBuf>,
    session: Option<Session>,
    st: Status,
    message: String,
    message_id: u64,
    editing: bool,
    tx: Option<Sender<Result<String>>>,
    results: Receiver<Result<String>>,
    budget: Budget,
    auto_seen: u32,
    auto_path: String,
    scan: Instant,
    paint: Instant,
    exporting: bool,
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
            fs::read(config())
                .ok()
                .and_then(|s| serde_json::from_slice(&s).ok())
                .unwrap_or_default()
        };
        // PID and handle values are session-local. Do not select unrelated windows on restart.
        settings.source.clear();
        settings.chat = 0;
        let auto_path = settings
            .other
            .remove("approvedAppPath")
            .and_then(|x| x.as_str().map(String::from))
            .unwrap_or_default();
        let (tx, results) = crossbeam_channel::unbounded();
        let mut a = Self {
            settings,
            live: None,
            sources: vec![],
            mics: vec![],
            clips: vec![],
            files,
            partials: vec![],
            session: None,
            st: Default::default(),
            message: String::new(),
            message_id: 0,
            editing: false,
            tx: Some(tx),
            results,
            budget: Budget::default(),
            auto_seen: 0,
            auto_path,
            scan: Instant::now() - Duration::from_secs(3),
            paint: Instant::now(),
            exporting: false,
            overlay: false,
            visible: true,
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
            probe: Some((win::now(), Instant::now(), false)),
        };
        a.refresh();
        a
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
    fn say(&mut self, text: impl Into<String>, w: &Window) {
        self.message = text.into();
        self.message_id += 1;
        if !w.is_visible() || w.is_minimized() || !win::foreground() {
            // SAFETY: native toast copies UTF-16 while on the window thread.
            unsafe { win::vr_notice(win::wide(&self.message).as_ptr()) }
        }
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
    fn hide(&mut self, w: &Window, view: &WebView) {
        self.reset_input(view);
        self.visible = false;
        self.probe = None;
        let _ = view.set_visible(false);
        if self.overlay {
            w.set_fullscreen(None);
            w.set_always_on_top(false);
            self.overlay = false;
        }
        w.set_visible(false);
    }
    fn show(&mut self, w: &Window, view: &WebView, overlay: bool) {
        if w.is_minimized() {
            w.set_minimized(false);
        }
        if overlay != self.overlay {
            self.reset_input(view);
            let mode = if overlay {
                let target = &self.live.as_ref().unwrap_or(&self.settings).source;
                let (hwnd, monitor) = self
                    .sources
                    .iter()
                    .find(|x| x.id == *target)
                    .map_or((0, 0), |s| (s.hwnd, s.monitor as i32));
                // SAFETY: handles are used as IDs, never dereferenced.
                let id = unsafe { win::vr_monitor(hwnd, monitor) };
                Some(Fullscreen::Borderless(
                    w.available_monitors().find(|m| m.hmonitor() == id),
                ))
            } else {
                None
            };
            w.set_always_on_top(overlay);
            w.set_fullscreen(mode);
            self.overlay = overlay;
        }
        w.set_visible(true);
        self.visible = true;
        let _ = view.set_visible(true);
        // SAFETY: cancels capture on our own controls only, on their UI thread.
        unsafe {
            win::vr_activate();
        }
        if win::foreground() {
            let _ = view.focus();
        }
        self.probe = Some((win::now(), Instant::now(), false));
        self.paint = Instant::now() - Duration::from_secs(2);
        self.refresh();
    }
    fn sync_visibility(&mut self, w: &Window, view: &WebView) {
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
        view.load_html(&html())?;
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
    fn start(&mut self, cmd: &str, t: i64) -> Result<()> {
        if let Some(s) = self.session.as_ref() {
            s.send(cmd, t);
            return Ok(());
        }
        ensure!(
            matches!(cmd, "record" | "replay"),
            "Сначала включите запись или повтор"
        );
        let target = win::sources()
            .into_iter()
            .find(|x| x.id == self.settings.source)
            .context("Выберите доступное окно игры")?;
        self.settings.validate(&target)?;
        fs::create_dir_all(&self.settings.dir).context("Не удалось открыть папку записей")?;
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
        Ok(())
    }
    fn change(&mut self, mut cfg: Settings) -> Result<()> {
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
        self.settings = cfg;
        self.persist()?;
        if update_keys {
            self.shortcuts(false)?;
        }
        Ok(())
    }
    fn action(&mut self, w: &Window, view: &WebView, v: Value, t: i64) -> Result<bool> {
        let cmd = v["cmd"].as_str().unwrap_or("");
        match cmd {
            "refresh" => {
                self.refresh();
            }
            "settings" => self.change(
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
            "replay" | "record" | "pause" | "clip" | "long" | "mark" => self.start(cmd, t)?,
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
                    let a = v["start"].as_f64().context("Укажите начало")?;
                    let b = v["end"].as_f64().context("Укажите конец")?;
                    let tx = self.tx.as_ref().unwrap().clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(files::remux(&file, Some((a, b))));
                    });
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
                ensure!(!self.exporting, "Восстановление уже запущено");
                self.exporting = true;
                let list = self.partials.clone();
                let tx = self.tx.as_ref().unwrap().clone();
                std::thread::spawn(move || {
                    for f in list {
                        let _ = tx.send(files::remux(&f, None));
                    }
                    let _ = tx.send(Ok("Восстановление завершено".to_string()));
                });
            }
            "toggle" if self.overlay && self.visible => self.hide(w, view),
            "toggle" | "overlay" => self.show(w, view, true),
            "show-panel" => self.show(w, view, false),
            "hide" => self.hide(w, view),
            "restart-panel" => {
                self.show(w, view, false);
                self.restart_panel(view)?;
            }
            "painted" => {
                if self.probe.is_some_and(|(id, _, _)| v["id"] == id) {
                    self.probe = None;
                }
            }
            "quit" => return Ok(true),
            _ => (),
        }
        Ok(false)
    }
    fn tick(&mut self, w: &Window, view: &WebView) -> bool {
        self.sync_visibility(w, view);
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
                        self.hide(w, view);
                    }
                    self.say(e.to_string(), w);
                }
            } else {
                log("Нет ответа WebView2 после перезапуска панели");
                if self.overlay {
                    self.hide(w, view);
                }
                self.say(
                    "Панель не отвечает. В трее выберите «Перезапустить панель»",
                    w,
                );
            }
        }
        while let Ok(r) = self.results.try_recv() {
            match r {
                Ok(text) => {
                    if text == "Восстановление завершено" {
                        self.exporting = false;
                    }
                    self.say(text, w)
                }
                Err(e) => {
                    log(&format!("Ошибка сохранения {e:#}"));
                    self.say(format!("Ошибка сохранения · {e}"), w)
                }
            }
            self.gallery();
            dirty = true
        }
        let updates = self
            .session
            .as_ref()
            .map(|s| s.rx.try_iter().collect::<Vec<_>>())
            .unwrap_or_default();
        for update in updates {
            match update {
                Update::State(st) => self.st = st,
                Update::Info(m) => {
                    self.say(m, w);
                    dirty = true
                }
                Update::Done => {
                    self.session = None;
                    self.live = None;
                    self.st = Status::default();
                    self.gallery();
                    dirty = true;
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
                        if let Err(e) = self.start("record", win::now()) {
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
            if (10..16).contains(&index) {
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
            let Some(cmd) = [
                "clip",
                "long",
                "record",
                "pause",
                "mark",
                "toggle",
                "show-panel",
                "quit",
                "replay",
                "restart-panel",
            ]
            .get(index as usize) else {
                break;
            };
            match self.action(w, view, json!({"cmd":cmd}), t) {
                Ok(true) => return true,
                Err(e) => self.say(e.to_string(), w),
                _ => (),
            }
            dirty = true;
        }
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
        // SAFETY: all native windows are destroyed once on the initializing thread.
        unsafe { win::vr_desktop_end() }
    }
}
fn html() -> String {
    include_str!("../ui/index.html")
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
    let diagnostic = check || tray_check || overlay_check || live_check;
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
    if !diagnostic && unsafe { win::vr_single() } == 0 {
        return Ok(());
    }
    let events = EventLoop::new();
    PROXY.with(|slot| {
        let _ = slot.set(events.create_proxy());
    });
    let window = WindowBuilder::new()
        // A redirected top-level surface can be opaque white behind WebView2,
        // hiding the game even though the document itself has an alpha channel.
        .with_no_redirection_bitmap(true)
        .with_title(if diagnostic {
            "VOID UI test"
        } else {
            "VOID//REPLAY"
        })
        .with_transparent(true)
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(960, 690))
        .with_min_inner_size(LogicalSize::new(800, 520))
        .build(&events)?;
    let dir = data().join("WebView");
    fs::create_dir_all(&dir)?;
    let mut context = WebContext::new(Some(dir));
    let library = Library::default();
    let media = library.clone();
    let (tx, rx) = crossbeam_channel::bounded(80);
    let view=WebViewBuilder::new_with_web_context(&mut context)
        .with_transparent(true).with_devtools(false)
        .with_https_scheme(true)
        .with_custom_protocol("clip".into(),move|_,req|serve(req,&media).unwrap_or_else(|_|Response::builder().status(404).body(Cow::Owned(Vec::new())).unwrap()))
        .with_html(html())
        .with_initialization_script("window.addEventListener('keydown',e=>{if(e.key==='Escape'&&!document.querySelector('dialog[open]')&&!document.fullscreenElement){window.ipc.postMessage(JSON.stringify({cmd:'hide'}))}},true)")
        .with_navigation_handler(|s|s=="about:blank"||s.starts_with("data:text/html"))
        .with_ipc_handler(move|req|{
            if req.body().len()<32768 && let Ok(v)=serde_json::from_str::<Value>(req.body())
                && tx.try_send((v,win::now())).is_ok(){wake();}
        })
        .build(&window)?;
    // SAFETY: tao keeps the HWND alive until after shutdown.
    ensure!(
        unsafe { win::vr_desktop(window.hwnd() as usize, diagnostic as i32, wake) } != 0,
        "Не удалось создать окно уведомлений VOID"
    );
    let mut app = App::init(library, test_dir.as_deref());
    if live_check {
        let src = fixture(args[2].to_string_lossy().parse::<u32>()?)?;
        app.settings.source = src.id;
        app.settings.before = 4;
        app.settings.after = 2;
        app.start("replay", win::now())?;
    }
    let mut tray = (tray_check || live_check).then(check::Tray::new);
    let mut overlay = overlay_check.then(check::Overlay::new);
    let mut failed = false;
    wake();
    if let Err(e) = app.shortcuts(false) {
        app.say(e.to_string(), &window)
    }
    let mut quit = false;
    let launched = Instant::now();
    let mut checked = false;
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => app.hide(&window, &view),
            Event::UserEvent(()) => {
                QUEUED.set(false);
                if check&&!checked&&launched.elapsed()>Duration::from_secs(3){
                    checked=true;
                    let url=serde_json::to_string(&app.clips.first().map(|x|&x["url"])).unwrap();
                    let _=view.evaluate_script(&format!(r#"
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
                for (v, t) in rx.try_iter() {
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
                    match app.action(&window, &view, v, t) {
                        Ok(true) => {
                            quit = true;
                            break;
                        }
                        Err(e) => app.say(format!("{e:#}"), &window),
                        _ => (),
                    }
                    if repaint {app.paint = Instant::now() - Duration::from_secs(2);}
                }
                if !quit {
                    quit = app.tick(&window, &view)
                }
                if let Some(test)=tray.as_mut(){
                    match test.step(&window,&view,&mut app){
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
                    match test.step(&window,&view,&mut app){
                        Ok(false)=>(),
                        Ok(true)=>{log("Overlay check: OK");quit=true;}
                        Err(e)=>{log(&format!("Overlay check: {e:#}"));failed=true;quit=true;}
                    }
                }
            }
            Event::LoopDestroyed => app.shutdown(&window),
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
        assert_eq!(
            (old.before, old.long, old.after),
            (new.before, new.long, new.after)
        );
    }
    #[test]
    fn keys() {
        assert_eq!(super::parse_key("PgDn").unwrap(), 0x22);
        assert_eq!(super::parse_key("Shift+PgDn").unwrap(), 0x40022);
        assert!(super::parse_key("F12").is_err())
    }
}
