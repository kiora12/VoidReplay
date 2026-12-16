use super::*;
use crate::{native as win, storage as files};
use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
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
    event_loop::{ControlFlow, EventLoop},
    platform::windows::WindowExtWindows,
    window::{Theme, Window, WindowBuilder},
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
            s.global as i32,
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
fn show(w: &Window, view: &WebView) {
    w.set_visible(true);
    w.set_minimized(false);
    w.set_focus();
    let _ = view.focus();
}
fn hide(w: &Window, view: &WebView) {
    let _=view.evaluate_script("document.querySelectorAll('video').forEach(x=>x.pause());document.querySelectorAll('dialog[open]').forEach(x=>x.close())");
    w.set_visible(false);
    w.set_always_on_top(false);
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
}
impl App {
    fn init(files: Library) -> Self {
        let mut settings: Settings = fs::read(config())
            .ok()
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default();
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
        };
        a.refresh();
        a
    }
    fn persist(&self) -> Result<()> {
        let mut config = self.settings.clone();
        config
            .other
            .insert("approvedAppPath".into(), json!(&self.auto_path));
        save(&config)
    }
    fn say(&mut self, text: impl Into<String>, w: &Window) {
        self.message = text.into();
        self.message_id += 1;
        if !w.is_visible() || w.is_minimized() || !win::foreground() {
            // SAFETY: native toast copies UTF-16 while on the window thread.
            unsafe { win::vr_notice(win::wide(&self.message).as_ptr()) }
        }
    }
    fn gallery(&mut self) {
        let (clips, paths, partials) = files::gallery(Path::new(&self.settings.dir));
        self.clips = clips;
        self.partials = partials;
        if let Ok(mut list) = self.files.write() {
            *list = paths
        }
    }
    fn refresh(&mut self) {
        self.sources = win::sources();
        self.mics = win::mics();
        self.gallery();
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
        self.settings = cfg;
        self.persist()?;
        self.shortcuts(false)
    }
    fn action(&mut self, w: &Window, view: &WebView, v: Value, t: i64) -> Result<bool> {
        let cmd = v["cmd"].as_str().unwrap_or("");
        match cmd {
            "refresh" => {
                self.refresh();
                self.shortcuts(false)?;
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
            "toggle" if win::foreground() && !w.is_minimized() => hide(w, view),
            "toggle" | "show-panel" => {
                self.refresh();
                w.set_always_on_top(cmd == "toggle");
                show(w, view);
            }
            "hide" => hide(w, view),
            "quit" => return Ok(true),
            _ => (),
        }
        Ok(false)
    }
    fn tick(&mut self, w: &Window, view: &WebView) -> bool {
        let mut dirty = false;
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
            let list = win::sources();
            let mut matching = list
                .iter()
                .filter(|x| !x.monitor && x.path.eq_ignore_ascii_case(&self.auto_path));
            if let Some(found) = matching.next() {
                if found.pid != self.auto_seen {
                    self.auto_seen = found.pid;
                    if matching.next().is_some() {
                        self.sources = list;
                        self.say(
                            "У игры несколько окон. Выберите нужное и начните запись вручную",
                            w,
                        );
                        return false;
                    }
                    self.settings.source = found.id.clone();
                    self.sources = list;
                    let _ = self.shortcuts(false);
                    if let Err(e) = self.start("record", win::now()) {
                        self.say(e.to_string(), w)
                    }
                    dirty = true;
                }
            } else if self.auto_seen != 0 && !win::alive(self.auto_seen) {
                self.auto_seen = 0;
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
            state["freeBytes"] = json!(win::free_space(Path::new(&self.settings.dir)));
            state["clips"] = json!(&self.clips);
            state["recoverable"] = json!(if self.st.active {
                0
            } else {
                self.partials.len()
            });
            let _ = view.evaluate_script(&format!("window.update?.({state})"));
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
pub fn launch() -> Result<()> {
    // SAFETY: one local UI instance per logon session. No user windows are captured here.
    if unsafe { win::vr_single() } == 0 {
        return Ok(());
    }
    let test_dir = std::env::args_os().skip(1).collect::<Vec<_>>();
    let check = test_dir.len() == 2 && test_dir[0] == "--check-ui";
    let events = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("VOID//REPLAY")
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(960, 690))
        .with_min_inner_size(LogicalSize::new(800, 520))
        .build(&events)?;
    let dir = data().join("WebView");
    fs::create_dir_all(&dir)?;
    let mut context = WebContext::new(Some(dir));
    let library = Library::default();
    let media = library.clone();
    let html=include_str!("../ui/index.html")
        .replace("<link rel=\"stylesheet\" href=\"style.css\">",&format!("<style>{}</style>",include_str!("../ui/style.css")))
        .replace("<script src=\"app.js\"></script>",&format!("<script>{}</script>",include_str!("../ui/app.js")))
        .replace("<head>",r#"<head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; media-src https://clip.localhost; img-src data: blob:; font-src data:">"#);
    let (tx, rx) = crossbeam_channel::bounded(80);
    let view=WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color((16,16,24,255)).with_devtools(false)
        .with_https_scheme(true)
        .with_custom_protocol("clip".into(),move|_,req|serve(req,&media).unwrap_or_else(|_|Response::builder().status(404).body(Cow::Owned(Vec::new())).unwrap()))
        .with_html(html)
        .with_initialization_script("window.addEventListener('keydown',e=>{if(e.key==='Escape'&&!document.querySelector('dialog[open]')&&!document.fullscreenElement){window.ipc.postMessage(JSON.stringify({cmd:'hide'}))}},true)")
        .with_navigation_handler(|s|s=="about:blank"||s.starts_with("data:text/html"))
        .with_ipc_handler(move|req|{if req.body().len()<32768&&let Ok(v)=serde_json::from_str::<Value>(req.body()){let _=tx.try_send((v,win::now()));}})
        .build(&window)?;
    // SAFETY: tao keeps the HWND alive until after shutdown.
    unsafe { win::vr_desktop(window.hwnd() as usize) }
    let mut app = App::init(library);
    if check {
        app.settings = Settings {
            dir: test_dir[1].to_string_lossy().to_string(),
            ..Default::default()
        };
        app.gallery();
        app.editing = true;
    }
    if let Err(e) = app.shortcuts(false) {
        app.say(e.to_string(), &window)
    }
    let mut quit = false;
    let launched = Instant::now();
    let mut checked = false;
    events.run(move |event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(55));
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => hide(&window, &view),
            Event::MainEventsCleared => {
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
                if check&&launched.elapsed()>Duration::from_secs(13){log("WebView check: timeout");quit=true;}
                for (v, t) in rx.try_iter() {
                    if check{
                        if v["cmd"]=="checked"{log(&format!("WebView check: {}",v["result"]));quit=true;}
                        continue;
                    }
                    match app.action(&window, &view, v, t) {
                        Ok(true) => {
                            quit = true;
                            break;
                        }
                        Err(e) => app.say(format!("{e:#}"), &window),
                        _ => (),
                    }
                    app.paint = Instant::now() - Duration::from_secs(2);
                }
                if !quit {
                    quit = app.tick(&window, &view)
                }
                if quit {
                    *flow = ControlFlow::Exit;
                }
            }
            Event::LoopDestroyed => app.shutdown(&window),
            _ => (),
        }
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn keys() {
        assert_eq!(super::parse_key("PgDn").unwrap(), 0x22);
        assert_eq!(super::parse_key("Shift+PgDn").unwrap(), 0x40022);
        assert!(super::parse_key("F12").is_err())
    }
}
