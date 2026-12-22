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
    blur_step: u8,
    scale_step: usize,
    editor_bounds: Vec<[i32; 5]>,
    editor_panes: usize,
    stale_viewport: Option<(u32, Vec<[i32; 5]>, usize)>,
}
impl Check {
    pub(super) fn new() -> Self {
        Self {
            stage: 0,
            since: Instant::now(),
            saved: Arc::default(),
            requested: false,
            blur_step: 0,
            scale_step: 0,
            editor_bounds: vec![],
            editor_panes: 0,
            stale_viewport: None,
        }
    }
    fn next(&mut self) {
        self.stage += 1;
        self.since = Instant::now();
        self.requested = false;
        log(&format!("UI step {}", self.stage));
    }
    // The test drives one ordered sequence of window transitions, indexed by stage.
    #[expect(clippy::too_many_lines, reason = "single diagnostic state machine")]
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
        let tabs = [
            Tab::Home,
            Tab::Quality,
            Tab::Audio,
            Tab::Hotkeys,
            Tab::Style,
            Tab::Gallery,
            Tab::Home,
        ];
        match self.stage {
            0..=6 | 8 | 10 | 12 | 14 | 17..=22 => {
                let overlay = matches!(self.stage, 8 | 12 | 14 | 17..=22);
                if overlay
                    && (win::find_overlay().is_none()
                        || elapsed < Duration::from_millis(450)
                        // A visible HWND can still be waiting for its first deferred
                        // paint. Require a successful SetWindowRgn for this opening.
                        // The stage timeout above still fails a missing first frame.
                        || app.overlay_view.lock().is_ok_and(|v| v.active && v.changes == 0)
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
                    if id >= 17 {
                        let Some(&tab) = tabs.get(id - 17) else { return };
                        let valid = app.overlay_view.lock().is_ok_and(|v| {
                            v.active
                                && v.ui.tab == tab
                                && !v.regions.is_empty()
                                && win::desktop::test_overlay_regions(
                                    app.overlay_window,
                                    &v.regions,
                                )
                        });
                        if !valid || !app.overlay {
                            log("UI FAIL · overlay settings region");
                            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                            return;
                        }
                        log(&format!("UI settings · {tab:?}"));
                    } else if overlay {
                        let Ok((rects, changes, panes)) = app
                            .overlay_view
                            .lock()
                            .map(|v| (v.regions.clone(), v.changes, v.panes.clone()))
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
                            || !win::desktop::test_passive_overlay(app.overlay_window)
                            || (count != 0 && count != panes.len())
                            || panes.len() + usize::from(id != 8) != rects.len()
                            || (id != 8
                                && rects
                                    .iter()
                                    .max_by_key(|r| r[2] - r[0])
                                    .is_some_and(|r| panes.contains(r)))
                            || rects.len() < expected
                            || !win::desktop::test_overlay_regions(app.overlay_window, &rects)
                        {
                            log("UI FAIL · unexpected window region or stale widget background");
                            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                            return;
                        }
                        #[cfg(windows)]
                        if id == 8 && std::env::var("VOID_TEST_FILTER").as_deref() == Ok("1") {
                            let ids = app.filter_windows.clone();
                            let count = ids.len();
                            if let Ok(task)=std::thread::Builder::new().name("filter-check".into()).spawn(move||{
                                let result=win::video::probe_exclusions(&ids);
                                log(&format!("WGC test · windows={count} (borderless,confirmed)={result:?}"));
                            }) {drop(task);}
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
                        if id == 8 {
                            log("PASSIVE OVERLAY PASS · WS_EX_NOACTIVATE, MA_NOACTIVATE, no focus");
                        }
                        if id == 12 {
                            log("TRANSPARENT TOOLBAR PASS · no native backdrop at 35%");
                        }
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
                    if self.stage == 8 {
                        let Ok(view) = app.overlay_view.lock() else { return };
                        let (count, valid) = win::desktop::test_glass();
                        let Some((changes, rects, panes)) = &self.stale_viewport else {
                            // Simulate the stale window left by a fullscreen game.
                            // Resize only this disposable viewport, never the display.
                            self.stale_viewport = Some((view.changes, view.regions.clone(), count));
                            drop(view);
                            ctx.send_viewport_cmd_to(
                                overlay_id(),
                                ViewportCommand::InnerSize(egui::vec2(777., 511.)),
                            );
                            ctx.request_repaint_of(overlay_id());
                            self.since = Instant::now();
                            return;
                        };
                        if view.changes <= *changes
                            || view.reflow
                            || view.regions != *rects
                            || !valid
                            || count != *panes
                            || !win::desktop::test_overlay_regions(app.overlay_window, rects)
                            || win::desktop::test_overlay_background() != Some([0; 4])
                        {
                            return;
                        }
                        log("OVERLAY RESIZE PASS · original hit mask, glass and backing restored");
                    }
                    if let Some(tab) = tabs.get(self.stage + 1) {
                        app.ui.tab = *tab;
                    }
                    if self.stage == 5 {
                        app.settings.theme = "glass".into();
                    }
                    if (17..22).contains(&self.stage) {
                        if let Some(&next) = tabs.get(self.stage - 16)
                            && let Ok(mut v) = app.overlay_view.lock()
                        {
                            v.ui.open_overlay_page(next);
                        }
                        self.next();
                        return;
                    }
                    if self.stage == 14 && self.scale_step == 0 {
                        let Ok(mut view) = app.overlay_view.lock() else { return };
                        let (count, valid) = win::desktop::test_glass();
                        if self.blur_step == 0 {
                            self.editor_bounds.clone_from(&view.regions);
                            self.editor_panes = count;
                        }
                        let enabled = self.blur_step != 1;
                        let expected = if enabled { self.editor_panes } else { 0 };
                        if view.ui.widget_blur() != enabled
                            || count != expected
                            || !valid
                            || view.regions != self.editor_bounds
                            || view.regions.iter().any(|r| r[4] == 0)
                            || !win::desktop::test_overlay_regions(
                                app.overlay_window,
                                &view.regions,
                            )
                            || win::desktop::test_overlay_background() != Some([0; 4])
                        {
                            drop(view);
                            log("UI FAIL · blur toggle changed the mask or left a stale backdrop");
                            let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                            return;
                        }
                        log(&format!(
                            "UI widget blur={enabled} native panes={count} · same editor mask"
                        ));
                        if self.blur_step < 2 {
                            view.ui.set_widget_blur(!enabled);
                            drop(view);
                            ctx.request_repaint_of(overlay_id());
                            self.blur_step += 1;
                            self.since = Instant::now();
                            return;
                        }
                        log("BLUR SWITCH PASS");
                    }
                    if self.stage == 14 {
                        const STEPS: &[(f32, f32)] = &[
                            (70., 85.),
                            (83., 85.),
                            (140., 85.),
                            (70., 35.),
                            (83., 35.),
                            (140., 35.),
                        ];
                        if let Some(&(scale, opacity)) =
                            self.scale_step.checked_sub(1).and_then(|i| STEPS.get(i))
                        {
                            let Some((bar, pane)) = app.overlay_view.lock().ok().and_then(|v| {
                                let rect = *v.regions.iter().min_by_key(|r| r[1])?;
                                Some((rect, v.panes.contains(&rect)))
                            }) else {
                                return;
                            };
                            // The egui screenshot is blind to USER32 pixels underneath.
                            // Inspect both the resized surface and caption activation.
                            let before = win::desktop::test_overlay_edge(bar, false);
                            let active = win::desktop::test_overlay_edge(bar, true);
                            let clean = |pixels: &Option<Vec<u32>>| {
                                pixels
                                    .as_ref()
                                    .is_some_and(|v| !v.is_empty() && v.iter().all(|&p| p == 0))
                            };
                            log(&format!(
                                "UI SCALE {scale} opacity={opacity} {bar:?} pane={pane} before={before:x?} active={active:x?}"
                            ));
                            if !clean(&before) || !clean(&active) || pane != (opacity >= 85.) {
                                log("UI FAIL · stale toolbar edge or unexpected acrylic");
                                let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                                return;
                            }
                        }
                        if let Some(&(scale, opacity)) = STEPS.get(self.scale_step) {
                            let Ok(mut view) = app.overlay_view.lock() else { return };
                            view.ui.test_toolbar_scale(scale, opacity);
                            drop(view);
                            ctx.request_repaint_of(overlay_id());
                            self.scale_step += 1;
                            self.since = Instant::now();
                            return;
                        }
                        log("SCALE EDGE PASS");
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
            16 => {
                if !app.visible || app.overlay || !win::test_notice() {
                    log("UI FAIL · panel or notice");
                    let _ = app.handle_command(ctx, UiCommand::Quit, win::now());
                    return;
                }
                app.set_visible(ctx, true, true);
                if let Ok(mut v) = app.overlay_view.lock() {
                    v.ui.open_overlay_page(Tab::Home);
                }
                self.next();
            }
            _ => {
                if !app.visible && !app.overlay && win::find_overlay().is_none() {
                    log("OVERLAY SETTINGS PASS · 6 pages");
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
