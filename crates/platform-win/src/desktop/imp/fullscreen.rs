//! A topmost window can make DXGI return the display to the desktop mode
//! even with `SWP_NOACTIVATE`. Keep the game visible using DWM's live client
//! view, only for the duration of this overlay. No write to the game HWND,
//! display configuration, cursor visibility counter or clipping rectangle.
use super::{
    BOOL, CreateWindowExW, DestroyWindow, GetForegroundWindow, GetModuleHandleW,
    GetWindowThreadProcessId, HOST_CLASS, HWND, LPARAM, LRESULT, MA_NOACTIVATE, PostMessageW, RECT,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos,
    WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_PAINT, WPARAM, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WindowHandle, display_bounds, minimized,
    monitor_of, overlay_input, own_window, visible, w,
};
use crate::desktop::FullscreenOrigin;
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use windows::Win32::{
    Graphics::{
        Dwm::{
            DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
            DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmRegisterThumbnail,
            DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
        },
        Gdi::{BLACKNESS, BeginPaint, EndPaint, PAINTSTRUCT, PatBlt},
    },
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetSystemMetrics, IDC_ARROW, LoadCursorW, SM_CMONITORS, SetCursor, WM_CLOSE,
            WM_DISPLAYCHANGE, WM_NCDESTROY, WM_SETCURSOR,
        },
    },
};

// The renderer is a separate process. Do not trust a recycled HWND, a hidden
// window, or the window that happened to be in front after a cold start.
fn identity(game: HWND) -> Option<FullscreenOrigin> {
    let mut pid = 0;
    // SAFETY: a borrowed USER32 handle and a writable DWORD on this stack.
    let tid = unsafe { GetWindowThreadProcessId(game, Some(&raw mut pid)) };
    (tid != 0 && pid != 0).then_some((game.0 as usize, pid, tid))
}

#[must_use]
pub fn fullscreen_origin() -> Option<FullscreenOrigin> {
    if !crate::foreground::exclusive_game() {
        return None;
    }
    identity(overlay_input::fullscreen_foreground()?)
}

fn foreground() -> HWND {
    // SAFETY: a borrowed snapshot. NULL is normal while DXGI relinquishes focus.
    unsafe { GetForegroundWindow() }
}

fn fit(source: RECT, area: RECT) -> Option<RECT> {
    let w = area.right.checked_sub(area.left)?;
    let h = area.bottom.checked_sub(area.top)?;
    let sx = source.right.checked_sub(source.left)?;
    let sy = source.bottom.checked_sub(source.top)?;
    if w <= 0 || h <= 0 || sx <= 0 || sy <= 0 {
        return None;
    }
    // Preserve the same aspect ratio as the recorder, including 4:3 stretched
    // by a display driver. Coordinates here are local to the destination HWND.
    let sx = i64::from(sx);
    let sy = i64::from(sy);
    let width = i32::try_from((i64::from(h) * sx / sy).clamp(1, i64::from(w))).ok()?;
    let height = i32::try_from((i64::from(w) * sy / sx).clamp(1, i64::from(h))).ok()?;
    let left = (w - width) / 2;
    let top = (h - height) / 2;
    Some(RECT { left, top, right: left + width, bottom: top + height })
}

/// This popup contains just the game image. It is deliberately separate from
/// the protected egui and glass windows. A monitor recording must include the
/// game here as well, never another application's pixels in the side margins.
struct Backdrop {
    window: HWND,
    thumbnail: Option<isize>,
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        if let Some(id) = self.thumbnail.take() {
            // SAFETY: exactly one registration, released before its destination.
            let _ = unsafe { DwmUnregisterThumbnail(id) };
        }
        // SAFETY: isolated popup created by this UI thread. No foreign window.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

unsafe extern "system" fn backdrop_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or_default()),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: called on WM_PAINT for a popup owned by this thread.
            let dc = unsafe { BeginPaint(hwnd, &raw mut paint) };
            let r = paint.rcPaint;
            if !dc.is_invalid() {
                // SAFETY: draw only in the invalidated area under the DWM visual.
                let _ = unsafe {
                    PatBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, BLACKNESS)
                };
            }
            // SAFETY: paired with this invocation's BeginPaint.
            let _ = unsafe { EndPaint(hwnd, &raw const paint) };
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            // SAFETY: the system arrow is shared. Only our own client area is involved.
            if let Ok(arrow) = unsafe { LoadCursorW(None, IDC_ARROW) } {
                // SAFETY: SetCursor does not change ShowCursor's reference count.
                let _ = unsafe { SetCursor(Some(arrow)) };
                return LRESULT(1);
            }
        }
        WM_DISPLAYCHANGE => {
            if let Some(view) = session().filter(|s| s.backdrop == hwnd)
                && let Some((_, area)) = display_bounds(monitor_of(view.overlay))
            {
                resize(view.overlay, area);
            }
        }
        // Alt+F4 is handled by the egui window. Do not destroy this resource
        // before the RAII owner unregisters the thumbnail.
        WM_CLOSE => return LRESULT(0),
        WM_NCDESTROY => {
            // SAFETY: remove precisely this subclass on final destruction.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(backdrop_proc), id) };
        }
        _ => {}
    }
    // SAFETY: all original message arguments are still valid.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

impl Backdrop {
    fn new(game: HWND) -> Option<Self> {
        // SAFETY: borrow the module that registered HOST_CLASS.
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        // SAFETY: independent hidden tool window. It has no foreign parent,
        // owner or input queue. The application owns both this HWND and its DC.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                HOST_CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )
        }
        .ok()?;
        let mut surface = Self { window, thumbnail: None };
        // SAFETY: static, data-free callback installed only on our own popup.
        if !unsafe { SetWindowSubclass(window, Some(backdrop_proc), 1, 0) }.as_bool() {
            return None;
        }
        // SAFETY: DWM owns the live image. The target is ours and the source
        // is the verified game window. No access to the game's rendering device.
        surface.thumbnail = Some(unsafe { DwmRegisterThumbnail(window, game) }.ok()?);
        Some(surface)
    }
}

// A brief unowned foreground is common in exclusive mode. Claim it only
// after two consecutive samples, once, and never after an Alt+Tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Game,
    Released,
    Requested,
    Controls,
}

#[derive(Clone, Copy)]
struct Session {
    overlay: HWND,
    game: HWND,
    origin: FullscreenOrigin,
    backdrop: HWND,
    thumbnail: isize,
    source: RECT,
    area: RECT,
    phase: Phase,
    opened: Instant,
}

thread_local! {
    // Drop the resources outside the borrow. Window creation, layout, focus
    // changes and destruction can all call into the window procedure again.
    static ACTIVE: RefCell<Option<(Session, Backdrop)>> = const { RefCell::new(None) };
}

fn session() -> Option<Session> {
    ACTIVE.try_with(|cell| cell.try_borrow().ok()?.as_ref().map(|v| v.0)).ok().flatten()
}

fn change(overlay: HWND, action: impl FnOnce(&mut Session)) -> bool {
    ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        let Some((view, _)) = active.as_mut().filter(|(s, _)| s.overlay == overlay) else {
            return false;
        };
        action(view);
        true
    })
}

pub(super) fn end(overlay: HWND) {
    let detached = ACTIVE.try_with(|cell| cell.borrow_mut().take_if(|(s, _)| s.overlay == overlay));
    drop(detached);
}

// A mode switch can expose the right/bottom of the desktop before the first
// WM_DISPLAYCHANGE. Reserve black margins immediately on a single display.
// Never extend a window onto a second display or scale the game prematurely.
fn initial_cover(source: RECT, outputs: i32, modes: Option<((i32, i32), (i32, i32))>) -> RECT {
    if let Some((live, (w, h))) = modes
        && outputs == 1
        && source.left == 0
        && source.top == 0
        && live == (source.right, source.bottom)
        && w >= source.right
        && h >= source.bottom
    {
        return RECT { right: w, bottom: h, ..source };
    }
    source
}

fn present(view: Session, area: RECT, cover: RECT) -> bool {
    let Some(dest) = fit(view.source, area) else { return false };
    let options = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION
            | DWM_TNP_OPACITY
            | DWM_TNP_VISIBLE
            | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: dest,
        opacity: 255,
        fVisible: BOOL(1),
        fSourceClientAreaOnly: BOOL(1),
        ..Default::default()
    };
    // SAFETY: live registration with stack-local properties, copied during the call.
    if unsafe { DwmUpdateThumbnailProperties(view.thumbnail, &raw const options) }.is_err() {
        return false;
    }
    // Keep the live image beneath any acrylic panes that already exist.
    let below = super::glass::windows().last().copied().unwrap_or(view.overlay);
    // SAFETY: both HWNDs belong to this thread. fit checked all dimensions.
    unsafe {
        SetWindowPos(
            view.backdrop,
            Some(below),
            cover.left,
            cover.top,
            cover.right - cover.left,
            cover.bottom - cover.top,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
        )
    }
    .is_ok()
}

#[must_use]
pub fn begin_fullscreen(handle: WindowHandle, origin: FullscreenOrigin) -> bool {
    let overlay = HWND(handle.0 as *mut _);
    let game = HWND(origin.0 as *mut _);
    if !own_window(overlay)
        || !overlay_input::started_over(overlay, game)
        || session().is_some()
        || fullscreen_origin() != Some(origin)
    {
        return false;
    }
    let Some((monitor, source)) = display_bounds(monitor_of(game)) else { return false };
    if monitor_of(overlay) != monitor {
        return false;
    }
    let Some(backdrop) = Backdrop::new(game) else { return false };
    let Some(thumbnail) = backdrop.thumbnail else { return false };
    let view = Session {
        overlay,
        game,
        origin,
        backdrop: backdrop.window,
        thumbnail,
        source,
        area: source,
        phase: Phase::Game,
        opened: Instant::now(),
    };
    // SAFETY: read-only count of displays in the current desktop topology.
    let outputs = unsafe { GetSystemMetrics(SM_CMONITORS) };
    let cover = initial_cover(source, outputs, crate::foreground::display_sizes(monitor));
    if foreground() != game || identity(game) != Some(origin) || !present(view, source, cover) {
        return false;
    }
    ACTIVE.with(|cell| *cell.borrow_mut() = Some((view, backdrop)));
    true
}

fn close(overlay: HWND) {
    // SAFETY: post only to our own egui viewport. All shutdown paths withdraw
    // the hit regions and return the renderer to the tray.
    let _ = unsafe { PostMessageW(Some(overlay), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

pub(super) fn resize(overlay: HWND, area: RECT) {
    if let Some(view) = session().filter(|s| s.overlay == overlay && s.area != area)
        && change(overlay, |s| s.area = area)
        && !present(view, area, area)
    {
        close(overlay);
    }
}

const HANDOFF: Duration = Duration::from_secs(2);

/// Defer an early second press until Windows completes the focus handoff.
///
/// Continue pumping native events. An explicit switch elsewhere never waits.
#[must_use]
pub fn pending_handoff(handle: WindowHandle) -> bool {
    session().is_some_and(|view| {
        view.overlay.0 as usize == handle.0
            && view.opened.elapsed() < HANDOFF
            && view.phase != Phase::Controls
            && !minimized(view.game)
            && matches!(focus(view), Focus::Game | Focus::None)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Game,
    None,
    Controls,
    Dialog,
    Other,
}

fn focus(view: Session) -> Focus {
    let current = foreground();
    if current == view.game {
        Focus::Game
    } else if current.0.is_null() {
        Focus::None
    } else if current == view.overlay {
        Focus::Controls
    } else if own_window(current) {
        Focus::Dialog
    } else {
        Focus::Other
    }
}

const fn next(phase: Phase, focus: Focus, opening: bool) -> Option<Phase> {
    match (phase, focus) {
        (_, Focus::Other) | (Phase::Controls, Focus::Game | Focus::None) => None,
        (_, Focus::Controls) => Some(Phase::Controls),
        (_, Focus::Game) => Some(Phase::Game),
        (_, Focus::Dialog) => Some(phase),
        (_, Focus::None) if !opening => None,
        (Phase::Game, Focus::None) => Some(Phase::Released),
        (Phase::Released | Phase::Requested, Focus::None) => Some(Phase::Requested),
    }
}

pub(super) fn poll(overlay: HWND) {
    let Some(view) = session().filter(|s| s.overlay == overlay) else { return };
    let current = focus(view);
    if identity(view.game) != Some(view.origin) || !visible(view.game) || current == Focus::Other {
        end(overlay);
        close(overlay);
        return;
    }
    let opening = view.opened.elapsed() <= HANDOFF;
    if minimized(view.game) {
        // A game may enforce minimize-on-deactivation. Only unwind a direct
        // opening transition, never restore a game minimized by the user.
        if !opening || matches!(current, Focus::Game | Focus::Dialog) {
            end(overlay);
        }
        close(overlay);
        return;
    }
    let Some(phase) = next(view.phase, current, opening) else {
        end(overlay);
        close(overlay);
        return;
    };
    if phase == view.phase || !change(overlay, |s| s.phase = phase) {
        return;
    }
    if phase == Phase::Requested && foreground().0.is_null() && visible(overlay) {
        // SAFETY: Windows already released the game. Never take the foreground
        // from any application, retry activation or synthesize keyboard input.
        let _ = unsafe { SetForegroundWindow(overlay) };
    }
}

pub(super) fn can_return(overlay: HWND, origin: FullscreenOrigin) -> bool {
    session().is_some_and(|s| {
        s.overlay == overlay
            && s.origin == origin
            && (foreground() == overlay
                || (s.opened.elapsed() <= HANDOFF && foreground().0.is_null()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_keeps_focus_unless_windows_yields_it() {
        assert_eq!(next(Phase::Game, Focus::Game, true), Some(Phase::Game));
        assert_eq!(next(Phase::Game, Focus::None, true), Some(Phase::Released));
        assert_eq!(next(Phase::Released, Focus::Game, true), Some(Phase::Game));
        assert_eq!(next(Phase::Released, Focus::None, true), Some(Phase::Requested));
        assert_eq!(next(Phase::Requested, Focus::Controls, true), Some(Phase::Controls));
        assert_eq!(next(Phase::Controls, Focus::Game, false), None);
        assert_eq!(next(Phase::Controls, Focus::Dialog, false), Some(Phase::Controls));
        for phase in [Phase::Game, Phase::Released, Phase::Requested, Phase::Controls] {
            assert_eq!(next(phase, Focus::None, false), None);
            assert_eq!(next(phase, Focus::Other, true), None);
            assert_eq!(next(phase, Focus::Other, false), None);
        }
    }

    #[test]
    fn first_frame_covers_only_the_single_display_about_to_expand() {
        let initial = RECT { left: 0, top: 0, right: 1280, bottom: 960 };
        let desktop = RECT { right: 1920, bottom: 1080, ..initial };
        let sizes = Some(((1280, 960), (1920, 1080)));
        assert_eq!(initial_cover(initial, 1, sizes), desktop);
        assert_eq!(initial_cover(initial, 2, sizes), initial);
        assert_eq!(initial_cover(initial, 1, None), initial);
        let shifted = RECT { left: -1280, right: 0, ..initial };
        assert_eq!(initial_cover(shifted, 1, sizes), shifted);
        assert_eq!(initial_cover(initial, 1, Some(((1440, 1080), (1920, 1080)))), initial);
        assert_eq!(initial_cover(initial, 1, Some(((1280, 960), (1080, 1920)))), initial);
    }

    #[test]
    fn live_image_keeps_the_capture_aspect_across_a_desktop_mode_switch() {
        let desktop = RECT { left: -1920, top: -20, right: 0, bottom: 1060 };
        for (w, h) in [(1440, 1080), (1280, 960), (1024, 768)] {
            let game = RECT { left: -w, top: 0, right: 0, bottom: h };
            assert_eq!(
                fit(game, desktop),
                Some(RECT { left: 240, top: 0, right: 1680, bottom: 1080 })
            );
            assert_eq!(fit(game, game), Some(RECT { left: 0, top: 0, right: w, bottom: h }));
        }
        let wide = RECT { left: 0, top: 0, right: 2560, bottom: 1080 };
        assert_eq!(fit(wide, desktop), Some(RECT { left: 0, top: 135, right: 1920, bottom: 945 }));
        assert!(fit(RECT::default(), desktop).is_none());
        assert!(fit(desktop, RECT { left: i32::MIN, right: i32::MAX, ..desktop }).is_none());
    }
}
