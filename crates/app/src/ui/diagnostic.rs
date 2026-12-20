//! Native renderer regression test. Only captures our own application surfaces.
use super::{UiCommand, VoidApp, data_dir, log, overlay_id, win};
use egui::{Context, ViewportCommand};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use void_ui::Tab;

pub(super) static PASSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) struct Check {
    stage: usize,
    since: Instant,
    saved: Arc<AtomicUsize>,
    requested: bool,
}
impl Check {
    pub(super) fn new() -> Self {
        Self { stage: 0, since: Instant::now(), saved: Arc::default(), requested: false }
    }
    fn next(&mut self) {
        self.stage += 1;
        self.since = Instant::now();
        self.requested = false;
        log(&format!("UI step {}", self.stage));
    }
    pub(super) fn tick(&mut self, app: &mut VoidApp, ctx: &Context) {
        let elapsed = self.since.elapsed();
        if elapsed > Duration::from_secs(7) {
            log(&format!(
                "UI TIMEOUT {} | overlay visible={} | {}",
                self.stage,
                win::find_overlay().is_some(),
                app.message
            ));
            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
            return;
        }
        if elapsed < Duration::from_millis(185) {
            return;
        }
        let pages = [
            Tab::Home,
            Tab::Quality,
            Tab::Audio,
            Tab::Hotkeys,
            Tab::Style,
            Tab::Gallery,
            Tab::Home,
        ];
        match self.stage {
            0..=6 | 8 | 10 | 12 | 14 => {
                let overlay = matches!(self.stage, 8 | 12 | 14);
                if overlay
                    && (win::find_overlay().is_none()
                        || elapsed < Duration::from_millis(450)
                        || app.settings.share_overlay != app.sharing_active)
                {
                    return;
                }
                if self.stage == 10
                    && (!app.visible || app.overlay || win::find_overlay().is_some())
                {
                    return;
                }
                if !self.requested {
                    let id = self.stage;
                    if overlay {
                        let Ok((rects, changes)) =
                            app.overlay_view.lock().map(|v| (v.regions.clone(), v.changes))
                        else {
                            return;
                        };
                        let expected = if id == 14 { 6 } else { 5 };
                        let (count, valid) = win::desktop::test_glass();
                        log(&format!(
                            "UI overlay {id} · {count} native backdrops · affinity ok={valid}"
                        ));
                        log(&format!("UI overlay {id} · {changes} region changes · {rects:?}"));
                        if !valid
                            || (count != 0 && count != rects.len())
                            || rects.len() < expected
                            || !win::desktop::test_overlay_regions(app.overlay_window, &rects)
                        {
                            log("UI FAIL · unexpected window region or stale widget background");
                            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                            return;
                        }
                        let pixels = win::desktop::test_overlay_background();
                        if pixels != Some([0; 4]) {
                            log(&format!(
                                "UI FAIL · overlay {id} stale or unreadable HWND background"
                            ));
                            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                            return;
                        }
                        log(&format!("UI overlay {id} · HWND background clear"));
                    }
                    let saved = Arc::clone(&self.saved);
                    let cmd =
                        ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
                            use std::io::Write;
                            let file = data_dir().join(format!(
                                "view-{id}-{}x{}.rgba",
                                image.width(),
                                image.height()
                            ));
                            let mut pixels = Vec::with_capacity(image.pixels().len() * 4);
                            for p in image.pixels() {
                                pixels.extend(p.to_srgba_unmultiplied());
                            }
                            if std::fs::File::create(file)
                                .and_then(|mut f| f.write_all(&pixels))
                                .is_ok()
                            {
                                saved.store(id + 1, Ordering::Release);
                            }
                        }));
                    if overlay {
                        ctx.send_viewport_cmd_to(overlay_id(), cmd);
                        ctx.request_repaint_of(overlay_id());
                    } else {
                        ctx.send_viewport_cmd(cmd);
                    }
                    self.requested = true;
                }
                if self.saved.load(Ordering::Acquire) == self.stage + 1 {
                    if let Some(tab) = pages.get(self.stage + 1) {
                        app.ui.tab = *tab;
                    }
                    if self.stage == 5 {
                        app.settings.theme = "glass".into();
                    }
                    if self.stage == 6 || overlay {
                        app.set_visible(ctx, false, false);
                        if win::desktop::test_glass().0 != 0 {
                            log("UI FAIL · native backdrops left visible");
                            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                            return;
                        }
                    }
                    self.next();
                }
            }
            7 => {
                app.settings.share_overlay = false;
                app.set_visible(ctx, true, true);
                self.next();
            }
            11 => {
                app.settings.share_overlay = true;
                app.settings.other.insert(
                    "overlayLayout".into(),
                    serde_json::json!({"toolbar":{"dim":0,"scale":140,"opacity":35}}),
                );
                app.set_visible(ctx, true, true);
                self.next();
            }
            13 => {
                if win::find_overlay().is_none() && !app.visible {
                    app.set_visible(ctx, true, true);
                    if let Ok(mut v) = app.overlay_view.lock() {
                        v.ui.customize_toolbar();
                    }
                    self.next();
                }
            }
            9 | 15 => {
                if win::find_overlay().is_none() && !app.visible {
                    win::test_open();
                    self.next();
                }
            }
            _ => {
                if app.visible && !app.overlay && win::test_notice() {
                    PASSED.store(true, Ordering::Release);
                    log(
                        "UI PASS · 6 pages, glass, 3 overlay backgrounds, editor, 2 tray returns, notice",
                    );
                } else {
                    log("UI FAIL · check panel or notice");
                }
                let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
            }
        }
    }
}
