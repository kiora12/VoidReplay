//! Isolated tests run real processes and pipes but never bind global keys or
//! open a user profile. The only possible recording source is our test pattern.
use super::{
    CaptureCommand, Context, Duration, Event, Host, Instant, ProcessId, Result, data_dir, ensure,
    files, fs, log, win,
};

fn until(host: &mut Host, what: &str, mut done: impl FnMut(&Host) -> bool) -> Result<()> {
    let start = Instant::now();
    loop {
        host.tick();
        if done(host) {
            log(&format!("CHECK {what} · {} ms", start.elapsed().as_millis()));
            return Ok(());
        }
        ensure!(start.elapsed() < Duration::from_secs(8) && !host.quitting, "Тайм-аут · {what}");
        ensure!(win::desktop::pump_background(15), "Отказ окна · {what}");
    }
}
fn pause(host: &mut Host, ms: u64) -> Result<()> {
    let start = Instant::now();
    until(host, "pump", |_| start.elapsed() >= Duration::from_millis(ms))
}
fn ready(host: &Host, overlay: bool) -> bool {
    host.ui.as_ref().is_some_and(|ui| {
        ui.ready
            && ui.closing.is_none()
            && ui.mode.requested.is_none()
            && ui.mode.actual == overlay
            && ui.windows.len() >= if overlay { 2 } else { 1 }
    })
}

fn verify_mode(host: &mut Host, overlay: bool) -> Result<()> {
    host.checked = None;
    host.ui.as_ref().context("Нет тестовой панели")?.send(Event::CheckMode)?;
    until(host, "window state", |h| h.checked.is_some())?;
    log(&format!("CHECK overlay, panelHidden = {:?}", host.checked));
    ensure!(host.checked == Some((overlay, overlay)), "Передний план VOID не соответствует режиму");
    Ok(())
}

fn cycle_open(host: &mut Host, cycle: i32) -> Result<()> {
    if cycle == 0 {
        win::desktop::test_open();
        until(host, "panel", |h| ready(h, false))?;
        pause(host, 300)?;
        verify_mode(host, false)?;
        // Enter through the panel button, then close with the hotkey.
        host.ui.as_ref().context("Нет тестовой панели")?.send(Event::CheckSwitch(true))?;
    } else {
        host.action(4, win::now())?;
    }
    until(host, "overlay", |h| ready(h, true))?;
    pause(host, 650)?;
    verify_mode(host, true)?;
    if cycle == 2 {
        // Return through the renderer's gallery button, then use the hotkey.
        host.ui.as_ref().context("Нет тестовой панели")?.send(Event::CheckSwitch(false))?;
        until(host, "return to panel", |h| ready(h, false))?;
        pause(host, 300)?;
        verify_mode(host, false)?;
        host.action(4, win::now())?;
        until(host, "return to overlay", |h| ready(h, true))?;
        pause(host, 350)?;
        verify_mode(host, true)?;
    }
    Ok(())
}

pub(super) fn run(host: &mut Host, args: &[String]) -> Result<()> {
    ensure!(host.diagnostic && host.ui.is_none(), "Недоступно вне тестового профиля");
    host.settings.share_overlay = true;
    host.settings.notifications = false;
    log("CHECK idle");
    pause(host, 1800)?;
    let recording = if let Some(pid) = args.get(3) {
        let src = crate::fixture(pid.parse()?)?;
        host.settings.source = src.id;
        host.settings.fast_nvenc = true;
        host.settings.before = 30;
        host.settings.mbps = 25;
        host.refresh_target();
        host.action(8, win::now())?;
        until(host, "replay without UI", |h| h.status.replay && h.status.seconds >= 1.8)?;
        true
    } else {
        false
    };
    let mut previous = 0;
    for cycle in 0..3 {
        cycle_open(host, cycle)?;
        let ui = host.ui.as_ref().context("Интерфейс преждевременно завершился")?;
        let pid = ui.process.id();
        ensure!(pid != previous && pid != std::process::id(), "UI не был выгружен");
        previous = pid;
        #[cfg(windows)]
        if cycle == 0 && std::env::var("VOID_TEST_FILTER").as_deref() == Ok("1") {
            let mut group = win::desktop::capture_windows();
            group.extend_from_slice(&ui.windows);
            let result = win::video::probe_exclusions(&group);
            log(&format!("CHECK WGC {} windows {result:?}", group.len()));
            ensure!(result.is_some_and(|(_, ok)| ok), "Фильтр окон интерфейса не подтверждён");
        }
        if cycle == 0 && recording {
            ui.send(Event::CheckClip)?;
            until(host, "clip through UI", |h| h.library >= 1)?;
        }
        if cycle == 0 {
            host.ui.as_ref().context("Нет тестовой панели")?.send(Event::CheckLastEdit)?;
        }
        if cycle == 1 {
            let ui = host.ui.as_mut().context("Нет тестовой панели")?;
            ui.process.kill()?;
            log("CHECK simulated renderer crash");
        } else {
            host.action(4, win::now())?;
        }
        until(host, "UI unloaded", |h| h.ui.is_none())?;
        ensure!(!win::alive(ProcessId(pid)), "Процесс интерфейса остался в памяти");
        ensure!(
            host.settings.keys.last().map(String::as_str) == Some("Alt+V") && !host.editing,
            "Потеряны настройки при закрытии интерфейса"
        );
        let before = host.status.seconds;
        pause(host, 950)?;
        ensure!(host.ui.is_none(), "Интерфейс сам открылся");
        if recording {
            ensure!(
                host.status.replay && host.status.seconds > before,
                "История прервалась при закрытии интерфейса"
            );
            log(&format!(
                "CHECK continuous {:.2}s drops={}",
                host.status.seconds, host.status.drops
            ));
        }
    }
    if recording {
        let start = host.status.seconds;
        host.action(0, win::now())?;
        until(host, "clip without UI", |h| h.library >= 2)?;
        let dir = std::path::Path::new(&host.settings.dir);
        let (clips, pending) = files::gallery(dir);
        ensure!(
            pending.is_empty()
                && clips.len() == 2
                && clips.iter().any(|c| c.duration >= start - 1.),
            "Не сохранена общая история повтора"
        );
        host.capture(CaptureCommand::Stop, win::now())?;
        until(host, "session stopped", |h| h.session.is_none())?;
    }
    log("CHECK idle after UI");
    pause(host, 1500)?;
    let lines = fs::read_to_string(data_dir().join("void.log"))?;
    ensure!(
        !lines.contains("unexpected visible panel"),
        "Главная панель появилась при запуске оверлея"
    );
    log("HOST PASS");
    Ok(())
}
