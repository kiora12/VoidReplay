//! Isolated --check-tray scenario. No synthetic DOM clicks or global input.
use super::*;
use wry::WebViewExtWindows;

const STEPS: [&str; 7] = [
    "gallery", "audio", "gallery", "audio", "gallery", "audio", "gallery",
];
const MINIMIZE: usize = 2;
const DOUBLE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Load,
    Hide,
    Hidden,
    Restore,
    Coordinates,
    Click,
    Done,
}

pub(super) struct Tray {
    start: Instant,
    since: Instant,
    opened: Instant,
    probe: Instant,
    phase: Phase,
    index: usize,
    ready: bool,
    point: Option<(i32, i32)>,
    refresh: bool,
    clicked: bool,
    error: Option<String>,
}

impl Tray {
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            since: now,
            opened: now,
            probe: now,
            phase: Phase::Load,
            index: 0,
            ready: false,
            point: None,
            refresh: false,
            clicked: false,
            error: None,
        }
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.since = Instant::now();
    }

    pub(super) fn ipc(&mut self, v: &Value) {
        if self.phase == Phase::Click && v["cmd"] == "refresh" {
            // This must come from the normal app.js navigation handler.
            self.refresh = true;
        }
        if v["cmd"] != "tray-check" || v["n"].as_u64() != Some(self.index as u64) {
            return;
        }
        match (self.phase, v["event"].as_str()) {
            (Phase::Load, Some("ready")) => self.ready = true,
            (Phase::Coordinates, Some("coords")) => {
                let coordinate = |key: &str| i32::try_from(v[key].as_i64()?).ok();
                self.point = coordinate("x").zip(coordinate("y"));
                if self.point.is_none() {
                    self.error = Some("некорректный центр кнопки".into());
                }
            }
            (Phase::Click, Some("clicked")) if v["page"] == STEPS[self.index] => {
                self.clicked = true;
            }
            (_, Some("error")) => {
                self.error = Some(v["reason"].as_str().unwrap_or("ошибка WebView").to_owned());
            }
            _ => {}
        }
    }

    pub(super) fn step(&mut self, hosts: &Hosts, app: &mut App) -> Result<bool> {
        let (w, view) = hosts.active(app.overlay);
        ensure!(
            !hosts.active(!app.overlay).0.is_visible(),
            "Второе окно не скрылось"
        );
        if self.phase == Phase::Done {
            return Ok(true);
        }
        let target = STEPS[self.index];
        let round = self.index + 1;
        if let Some(reason) = self.error.take() {
            bail!("Трей, цикл {round}, вкладка {target} — {reason}");
        }
        let timeout = if self.phase == Phase::Load { 5 } else { 3 };
        if self.start.elapsed() >= Duration::from_secs(20)
            || self.since.elapsed() >= Duration::from_secs(timeout)
        {
            bail!(
                "Трей, цикл {round}, вкладка {target} — нет ответа на этапе {:?}. Видимость {}, свёрнуто {}, refresh {}, смена вкладки {}",
                self.phase,
                w.is_visible(),
                w.is_minimized(),
                self.refresh,
                self.clicked
            );
        }
        match self.phase {
            Phase::Load if self.ready => self.enter(Phase::Hide),
            Phase::Load if self.probe.elapsed() >= Duration::from_millis(150) => {
                self.probe = Instant::now();
                view.evaluate_script(
                    r#"if (typeof window.update === 'function' && document.readyState === 'complete'
                         && document.querySelector('[data-nav][aria-current="page"]')) {
                           window.ipc.postMessage(JSON.stringify({cmd:'tray-check',n:0,event:'ready'}));
                       }"#,
                )?;
            }
            Phase::Hide => {
                self.refresh = false;
                self.clicked = false;
                self.point = None;
                if self.index == MINIMIZE {
                    w.set_minimized(true);
                } else {
                    app.hide(hosts);
                }
                self.enter(Phase::Hidden);
            }
            Phase::Hidden => {
                let hidden = if self.index == MINIMIZE {
                    w.is_minimized()
                } else {
                    !w.is_visible()
                };
                if hidden && self.since.elapsed() >= Duration::from_millis(130) {
                    self.opened = Instant::now();
                    // SAFETY: Post to this test instance's own tray host. Its
                    // native callback queues the same command as a user click.
                    unsafe {
                        win::vr_test_open();
                        if self.index == DOUBLE {
                            win::vr_test_open();
                        }
                    }
                    self.enter(Phase::Restore);
                }
            }
            Phase::Restore if w.is_visible() && !w.is_minimized() => {
                self.enter(Phase::Coordinates);
                let script = ARM
                    .replace("@N@", &self.index.to_string())
                    .replace("@PAGE@", target);
                view.evaluate_script(&script)?;
            }
            Phase::Coordinates if self.point.is_some() => {
                let (x, y) = self.point.take().unwrap();
                let mut browser = 0u32;
                // SAFETY: the WebView, root HWND and output pointer are live
                // on the owning UI thread. The helper validates child ancestry.
                let result = unsafe {
                    view.webview().BrowserProcessId(&mut browser)?;
                    win::vr_test_click(w.hwnd() as usize, x, y, browser)
                };
                ensure!(
                    result == 1,
                    "Трей, цикл {round} — не удалось отправить нажатие в WebView для {target} ({x}, {y}), код {result}"
                );
                self.enter(Phase::Click);
            }
            Phase::Click if self.clicked && self.refresh => {
                ensure!(
                    w.is_visible() && !w.is_minimized(),
                    "Окно снова скрылось после клика"
                );
                log(&format!(
                    "Tray check {round}/{} {target} {} ms",
                    STEPS.len(),
                    self.opened.elapsed().as_millis()
                ));
                self.index += 1;
                self.enter(if self.index == STEPS.len() {
                    Phase::Done
                } else {
                    Phase::Hide
                });
            }
            _ => {}
        }
        Ok(self.phase == Phase::Done)
    }
}

// Each reply identifies this pass. Only observe the button and the original
// navigation handler. Do not alter focus, page selection, or the click target.
const ARM: &str = r#"
(() => {
  const n = @N@, page = '@PAGE@';
  const send = (event, fields = {}) =>
    window.ipc.postMessage(JSON.stringify({cmd:'tray-check',n,event,...fields}));
  const fail = reason => send('error',{reason});
  const painted = fn => requestAnimationFrame(() => requestAnimationFrame(fn));
  const current = () => document.querySelector('[data-nav][aria-current="page"]')?.dataset.nav;
  painted(() => {
    const b = document.querySelector('[data-nav="' + page + '"]');
    const before = current();
    if (document.visibilityState !== 'visible' || !innerWidth || !innerHeight)
      return fail('WebView остался скрыт');
    if (!b || b.disabled || !before || before === page)
      return fail('нет доступного перехода на выбранную вкладку');
    const r = b.getBoundingClientRect();
    const x = Math.round(r.left + r.width / 2), y = Math.round(r.top + r.height / 2);
    if (!r.width || !r.height || !b.contains(document.elementFromPoint(x, y)))
      return fail('кнопка перекрыта или у неё нулевой размер');
    b.addEventListener('click', e => {
      if (!e.isTrusted) return fail('получено программное событие DOM');
      painted(() => {
        const section = document.getElementById(page);
        if (document.visibilityState !== 'visible' || current() !== page ||
            !section || section.hidden || !section.getClientRects().length ||
            !document.getElementById(before)?.hidden)
          return fail('нажатие получено, но содержимое вкладки не сменилось');
        send('clicked',{page});
      });
    }, {once:true});
    send('coords',{x,y});
  });
})()
"#;

pub(super) struct Overlay {
    step: u8,
    since: Instant,
    requested: bool,
    reply: Option<Value>,
    live: bool,
    saved: bool,
}

impl Overlay {
    pub(super) fn new() -> Self {
        Self {
            step: 0,
            since: Instant::now(),
            requested: false,
            reply: None,
            live: false,
            saved: false,
        }
    }

    pub(super) fn live() -> Self {
        Self {
            live: true,
            ..Self::new()
        }
    }

    pub(super) fn ipc(&mut self, v: &Value) {
        if v["cmd"] == "overlay-point" && v["step"] == self.step {
            self.reply = Some(v.clone());
        }
    }

    fn advance(&mut self) {
        log(&format!(
            "Overlay step {} in {} ms",
            self.step,
            self.since.elapsed().as_millis()
        ));
        self.step += 1;
        self.since = Instant::now();
        self.requested = false;
    }

    pub(super) fn step(&mut self, hosts: &Hosts, app: &mut App) -> Result<bool> {
        let (w, view) = hosts.active(app.overlay);
        ensure!(
            !hosts.active(!app.overlay).0.is_visible(),
            "Второе окно не скрылось"
        );
        ensure!(
            self.since.elapsed() < Duration::from_secs(8),
            "Таймаут оверлея на шаге {}",
            self.step
        );
        if let Some(v) = self.reply.take() {
            ensure!(v["error"].is_null(), "Шаг {} — {}", self.step, v["error"]);
            if self.step == 8 {
                // SAFETY: this is an isolated diagnostic native host on the UI
                // thread with no tray registration or global hotkeys.
                let notification = unsafe { vr_test_notice() };
                ensure!(
                    notification == 1,
                    "Нативное уведомление не прошло проверку, код {notification}"
                );
                log("Native notice check: OK");
                if self.live {
                    ensure!(
                        self.saved
                            && app.st.replay
                            && app.st.seconds > 4.0
                            && !app.clips.is_empty(),
                        "Повтор или экспорт прервался"
                    );
                    log(&format!(
                        "Replay survived panel recovery: {:.2} s, {} drops",
                        app.st.seconds, app.st.drops
                    ));
                }
                return Ok(true);
            }
            let x = i32::try_from(v["x"].as_i64().context("Нет X")?)?;
            let y = i32::try_from(v["y"].as_i64().context("Нет Y")?)?;
            let mut browser = 0;
            // SAFETY: clicks are restricted to this diagnostic WebView.
            let sent = unsafe {
                view.webview().BrowserProcessId(&mut browser)?;
                win::vr_test_click(w.hwnd() as usize, x, y, browser)
            };
            ensure!(sent == 1, "Нажатие {} не доставлено ({sent})", self.step);
            if self.live && self.step == 1 && !self.saved {
                self.saved = true;
                self.requested = false;
                return Ok(false);
            }
            self.advance();
            return Ok(false);
        }
        if self.requested || app.probe.is_some() {
            return Ok(false);
        }
        let hidden = app
            .settings
            .other
            .get("overlayLayout")
            .is_some_and(|v| v["audio"]["hidden"] == true);
        let button = match self.step {
            0 if self.since.elapsed() > Duration::from_millis(750) => "#open-overlay",
            1 if app.overlay && self.live && !self.saved && app.st.seconds >= 2.0 => {
                "[data-overlay-cmd=clip]"
            }
            1 if app.overlay && (!self.live || self.saved) => "[data-widget-toggle=audio]",
            2 if hidden => "#overlay-settings",
            3 if !app.overlay && w.fullscreen().is_none() => {
                if self.live {
                    // Simulate an unresponsive document. Only the UI may restart.
                    view.evaluate_script("window.update = undefined")?;
                    app.show(hosts, false);
                } else {
                    app.restart_panel(view)?;
                }
                self.advance();
                return Ok(false);
            }
            4 => {
                app.hide(hosts);
                app.action(hosts, json!({"cmd":"toggle"}), win::now())?;
                self.advance();
                return Ok(false);
            }
            5 if app.overlay && hidden => "[data-widget-toggle=audio]",
            6 if !hidden => "#overlay-close",
            7 if !w.is_visible() && !app.overlay => {
                // SAFETY: this test runs on the diagnostic host's owner thread.
                unsafe {
                    win::vr_test_open();
                }
                self.advance();
                return Ok(false);
            }
            8 if w.is_visible()
                && w.fullscreen().is_none()
                && (!self.live || !app.clips.is_empty()) =>
            {
                "#open-overlay"
            }
            _ => return Ok(false),
        };
        ensure!(
            w.fullscreen().is_some() == app.overlay,
            "Режим окна не совпадает с панелью"
        );
        self.requested = true;
        view.evaluate_script(
            &OVERLAY_PROBE
                .replace("@STEP@", &self.step.to_string())
                .replace("@BUTTON@", button),
        )?;
        Ok(false)
    }
}
const OVERLAY_PROBE: &str = r#"
(() => {
  const step=@STEP@, selector='@BUTTON@';
  const report=fields=>window.ipc.postMessage(JSON.stringify({cmd:'overlay-point',step,...fields}));
  requestAnimationFrame(()=>requestAnimationFrame(()=>{
    const active=document.body.classList.contains('overlay-active');
    if(document.documentElement.dataset.surface!==(active?'overlay':'panel')) return report({error:'Другой WebView'});
    if(active!==[1,2,5,6].includes(step)) return report({error:'Режим интерфейса'});
    if(active){
      const rects=[];
      for (const id of ['overlay-toolbar','widget-capture','widget-audio','widget-clips','widget-quality']){
        const node=document.getElementById(id);
        if(!node || node.hidden!==(id==='widget-audio' && [2,5].includes(step))) return report({error:id});
        if(node.hidden)continue;
        const r=node.getBoundingClientRect();
        if(!r.height||!r.width||r.left<0||r.top<0||r.right>innerWidth+1||r.bottom>innerHeight+1)
          return report({error:'Границы '+id});
        if(rects.some(p=>r.left<p.right && r.right>p.left && r.top<p.bottom && r.bottom>p.top))
          return report({error:'Перекрытие '+id});
        rects.push(r);
      }
    }
    const b=document.querySelector(selector);
    if(!b)return report({error:selector});
    const r=b.getBoundingClientRect(), x=Math.round(r.left+r.width/2),y=Math.round(r.top+r.height/2);
    if(!b.contains(document.elementFromPoint(x,y)))return report({error:'Недоступная кнопка '+selector});
    report({x,y});
  }));
})()
"#;

pub(super) struct Standalone {
    since: Instant,
    count: usize,
    shown: bool,
    pending: Option<bool>,
}
impl Standalone {
    pub(super) fn new() -> Self {
        Self {
            since: Instant::now(),
            count: 0,
            shown: false,
            pending: None,
        }
    }
    pub(super) fn step(&mut self, hosts: &Hosts, app: &mut App) -> Result<bool> {
        ensure!(
            !hosts.panel.window.is_visible(),
            "Панель всплыла при открытии из трея"
        );
        ensure!(
            self.since.elapsed() < Duration::from_secs(5),
            "Нет ответа на вызов оверлея"
        );
        ensure!(
            app.overlay == self.shown && hosts.overlay.window.is_visible() == self.shown,
            "Не совпали состояние и видимость оверлея"
        );
        if app.probe.is_some() || self.since.elapsed() < Duration::from_millis(330) {
            return Ok(false);
        }
        if self.count == 5 {
            ensure!(
                !app.settings.share_overlay && !app.share_overlay_active,
                "Не отключился показ оверлея"
            );
            ensure!(
                app.settings.notifications,
                "Уведомления выключены по умолчанию"
            );
            app.action(hosts, json!({"cmd":"test-notice"}), win::now())?;
            let mut cfg = app.settings.clone();
            cfg.notifications = false;
            app.change(hosts, cfg.clone())?;
            ensure!(
                app.preview_notice().is_err(),
                "Отключённые уведомления показываются"
            );
            cfg.notifications = true;
            app.change(hosts, cfg)?;
            app.preview_notice()?;
            log("Notice default, preview, off and on: OK");
            return Ok(true);
        }
        if self.shown {
            if let Some(target) = self.pending {
                if app.settings.share_overlay != target || app.share_overlay_active != target {
                    return Ok(false);
                }
                self.pending = None;
                log(&format!("Share toggle in WebView: {target}"));
            } else if matches!(self.count, 0 | 2) {
                self.pending = Some(self.count == 0);
                hosts.overlay.view.evaluate_script(
                    "document.getElementById('overlay-style').click();document.getElementById('share-overlay-editor').click();"
                )?;
                return Ok(false);
            } else {
                ensure!(
                    app.share_overlay_active == (self.count == 1),
                    "Состояние показа сменилось после повторного открытия"
                );
            }
        }
        app.action(hosts, json!({"cmd":"toggle"}), win::now())?;
        if self.shown {
            self.count += 1;
        }
        self.shown = !self.shown;
        self.since = Instant::now();
        Ok(false)
    }
}
