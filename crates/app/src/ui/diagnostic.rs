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
            0..=6 | 8 | 10 | 12 => {
                let overlay = self.stage == 8 || self.stage == 12;
                if overlay
                    && (win::find_overlay().is_none()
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
                    if self.stage == 6 || self.stage == 8 || self.stage == 12 {
                        app.set_visible(ctx, false, false);
                    }
                    self.next();
                }
            }
            7 => {
                app.set_visible(ctx, true, true);
                self.next();
            }
            11 => {
                app.settings.share_overlay = true;
                app.set_visible(ctx, true, true);
                if let Ok(mut v) = app.overlay_view.lock() {
                    v.ui.customize_toolbar();
                }
                self.next();
            }
            13 => {
                if win::find_overlay().is_none() && !app.visible {
                    win::test_open();
                    self.next();
                }
            }
            9 => {
                if win::find_overlay().is_none() && !app.visible {
                    win::test_open();
                    self.next();
                }
            }
            _ => {
                if app.visible && !app.overlay && win::test_notice() {
                    PASSED.store(true, Ordering::Release);
                    log("UI PASS · 6 pages, glass, overlay, editor, 2 tray returns, notice");
                } else {
                    log("UI FAIL · check panel or notice");
                }
                let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
            }
        }
    }
}
