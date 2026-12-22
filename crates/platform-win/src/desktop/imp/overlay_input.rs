//! Keep focus with the game for as long as it owns the foreground.
//! Only the widget hit regions receive mouse messages. Never hook or inject input.
use super::{
    ClientToScreen, GWL_EXSTYLE, GetClientRect, GetForegroundWindow, GetWindowLongPtrW, HWND,
    KillTimer, LPARAM, LRESULT, MA_NOACTIVATE, POINT, PostMessageW, RECT, SWP_NOACTIVATE, SetTimer,
    WM_MOUSEACTIVATE, WM_TIMER, WPARAM, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    display_bounds, from_wide_nul, minimized, monitor_of, own_window, visible,
};
use std::cell::Cell;
use windows::Win32::UI::{
    Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
    WindowsAndMessaging::{
        GetClassNameW, GetDesktopWindow, GetShellWindow, STYLESTRUCT, SendMessageW, WINDOWPOS,
        WM_CLOSE, WM_NCDESTROY, WM_SHOWWINDOW, WM_STYLECHANGING, WM_WINDOWPOSCHANGING,
    },
};

const ESCAPE_TIMER: usize = 0x564f_4944;

#[derive(Clone, Copy)]
struct Passive {
    window: HWND,
    game: HWND,
    escape_down: bool,
}

thread_local! {
    static PASSIVE: Cell<Option<Passive>> = const { Cell::new(None) };
}

const fn covers_display(origin: POINT, client: RECT, area: RECT) -> bool {
    // Measure the client rather than the invisible resize frame. A maximized
    // application with a caption or a taskbar must still accept keyboard input.
    origin.x <= area.left
        && origin.y <= area.top
        && origin.x.saturating_add(client.right) >= area.right
        && origin.y.saturating_add(client.bottom) >= area.bottom
}

pub(super) fn fullscreen_foreground() -> Option<HWND> {
    // SAFETY: all three handles are borrowed, read-only snapshots.
    let active = unsafe { GetForegroundWindow() };
    if active.0.is_null() || own_window(active) || !visible(active) || minimized(active)
        // SAFETY: desktop window is owned by USER32.
        || active == unsafe { GetDesktopWindow() }
        // SAFETY: shell window can be null, never dereferenced.
        || active == unsafe { GetShellWindow() }
    {
        return None;
    }
    let mut name = [0_u16; 64];
    // SAFETY: GetClassNameW is bounded by the provided writable slice.
    let _ = unsafe { GetClassNameW(active, &mut name) };
    let class = from_wide_nul(&name);
    if matches!(class.as_str(), "WorkerW" | "Progman" | "Shell_TrayWnd") {
        return None;
    }
    // SDL can report a smaller client than the monitor while CS2 is scaling
    // a 4:3 image. Do not request keyboard focus even during that transition.
    if passive_game_class(&class) {
        return Some(active);
    }
    let (_, area) = display_bounds(monitor_of(active))?;
    let mut client = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: both calls write into initialized, caller-owned local buffers.
    unsafe { GetClientRect(active, &raw mut client) }.ok()?;
    // SAFETY: translate the same window's client origin to physical desktop pixels.
    if !unsafe { ClientToScreen(active, &raw mut origin) }.as_bool() {
        return None;
    }
    covers_display(origin, client, area).then_some(active)
}

fn passive_game_class(class: &str) -> bool {
    ["SDL_app", "SDL3_app", "Valve001"].iter().any(|name| class.eq_ignore_ascii_case(name))
}

pub(super) fn prepare(window: HWND, diagnostic: bool) {
    // The test exercises the passive policy without interacting with other apps.
    let game = if diagnostic {
        Some(HWND::default())
    } else {
        super::fullscreen::prepared()
            .map(|origin| HWND(origin.0 as *mut _))
            .or_else(fullscreen_foreground)
    };
    PASSIVE.set(game.map(|game| Passive { window, game, escape_down: true }));
}

pub(super) fn passive(window: HWND) -> bool {
    PASSIVE.get().is_some_and(|s| s.window == window)
}

pub(super) fn started_over(window: HWND, game: HWND) -> bool {
    PASSIVE.get().is_some_and(|s| s.window == window && s.game == game)
}

pub(super) fn check(window: HWND) -> bool {
    if !passive(window) || !own_window(window) {
        return false;
    }
    // SAFETY: query this UI thread's diagnostic child viewport.
    let ex = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) };
    // SAFETY: synchronous, value-only query to our own subclass, no physical clicks.
    let result = unsafe {
        SendMessageW(window, WM_MOUSEACTIVATE, Some(WPARAM(window.0 as usize)), Some(LPARAM(0)))
    };
    ex & isize::try_from(WS_EX_NOACTIVATE.0).unwrap_or_default() != 0
        && result.0 == isize::try_from(MA_NOACTIVATE).unwrap_or_default()
        // SAFETY: read-only query; do not activate any application in the diagnostic.
        && unsafe { GetForegroundWindow() } != window
}

fn poll_escape(mut state: Passive) {
    if !visible(state.window) || state.game.0.is_null()
        // SAFETY: never observe input in another foreground application.
        || unsafe { GetForegroundWindow() } != state.game
    {
        state.escape_down = true;
    } else {
        // SAFETY: read only the current Escape level during a visible passive
        // overlay. No hooks, suppression, synthetic keys, or stored key history.
        let held = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } < 0;
        if held && !state.escape_down {
            // SAFETY: post a close request only to the current overlay, never the game.
            let _ = unsafe { PostMessageW(Some(state.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        state.escape_down = held;
    }
    PASSIVE.set(Some(state));
}

/// Called only from the owning window's subclass. For style and position
/// notifications, LPARAM is the live mutable structure supplied by USER32.
pub(super) unsafe fn filter(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let state = PASSIVE.get().filter(|s| s.window == hwnd)?;
    match msg {
        WM_MOUSEACTIVATE => {
            return Some(LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or_default()));
        }
        WM_WINDOWPOSCHANGING if lp.0 != 0 => {
            // SAFETY: writable WINDOWPOS is borrowed only for this message.
            let pos = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
            if pos.hwnd == hwnd {
                pos.flags |= SWP_NOACTIVATE;
            }
        }
        WM_STYLECHANGING
            if lp.0 != 0 && wp.0.to_le_bytes().starts_with(&GWL_EXSTYLE.0.to_le_bytes()) =>
        {
            // SAFETY: for GWL_EXSTYLE USER32 lends us this mutable STYLESTRUCT.
            // winit rewrites styles after ShowWindow; preserve the passive bits.
            let style = unsafe { &mut *(lp.0 as *mut STYLESTRUCT) };
            style.styleNew =
                (style.styleNew | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
        }
        WM_SHOWWINDOW if wp.0 != 0 && !state.game.0.is_null() => {
            // SAFETY: an HWND timer, no callback or pointer to outlive the window.
            let _ = unsafe { SetTimer(Some(hwnd), ESCAPE_TIMER, 25, None) };
        }
        WM_TIMER if wp.0 == ESCAPE_TIMER => {
            poll_escape(state);
            super::fullscreen::poll(hwnd);
            return Some(LRESULT(0));
        }
        WM_SHOWWINDOW | WM_NCDESTROY => {
            // SAFETY: remove only the timer owned by this viewport.
            let _ = unsafe { KillTimer(Some(hwnd), ESCAPE_TIMER) };
            if msg == WM_NCDESTROY {
                PASSIVE.set(None);
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_source_windows_never_require_full_display_coverage_for_passive_input() {
        for class in ["SDL_app", "SDL3_APP", "Valve001"] {
            assert!(passive_game_class(class));
        }
        assert!(!passive_game_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn fullscreen_client_is_distinct_from_desktop_maximize() {
        for (x, y, width, height) in [(0, 0, 1280, 960), (-1920, -180, 1920, 1080)] {
            let area = RECT { left: x, top: y, right: x + width, bottom: y + height };
            let client = RECT { right: width, bottom: height, ..RECT::default() };
            assert!(covers_display(POINT { x, y }, client, area));
            assert!(!covers_display(POINT { x, y: y + 30 }, client, area));
            assert!(!covers_display(POINT { x, y }, RECT { bottom: height - 40, ..client }, area));
        }
    }
}
