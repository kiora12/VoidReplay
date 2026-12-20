//! Local system backdrops. A full-screen DWM material ignores even a complex
//! window region. Each non-activating popup therefore covers just one panel.
//! The egui viewport above it handles all input and draws the entire UI.
//! If acrylic is unavailable, the viewport's own translucent paint remains.
use super::{
    BOOL, ClientToScreen, CreateWindowExW, DWMWA_SYSTEMBACKDROP_TYPE, DestroyWindow,
    DwmSetWindowAttribute, GetModuleHandleW, GetWindowDisplayAffinity, HDC, HOST_CLASS, HRGN,
    HTTRANSPARENT, HWND, LPARAM, LRESULT, MA_NOACTIVATE, POINT, RefCell, SWP_NOACTIVATE,
    SWP_NOCOPYBITS, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowPos,
    SetWindowRgn, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST,
    WPARAM, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, c_void,
    empty_region, erase_underlay, visible, w, widget_region,
};
use windows::Win32::Graphics::Dwm::{
    DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMSBT_TRANSIENTWINDOW,
    DwmEnableBlurBehindWindow,
};
use windows::Win32::UI::{Shell::SetWindowSubclass, WindowsAndMessaging::WM_NCDESTROY};
thread_local! {
    static PROTECT_NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SHARED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PANES: RefCell<Vec<Pane>> = const { RefCell::new(Vec::new()) };
}

struct Pane {
    hwnd: HWND,
    shared: bool,
    bounds: Option<[i32; 5]>,
}
impl Drop for Pane {
    fn drop(&mut self) {
        // SAFETY: each pane owns one popup created on this thread.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}
unsafe extern "system" fn pane_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or_default());
    }
    if msg == WM_ERASEBKGND && erase_underlay(hwnd, HDC(wp.0 as *mut c_void)) {
        return LRESULT(1);
    }
    if msg == WM_NCDESTROY {
        // SAFETY: release the per-window callback at final destruction.
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(pane_proc), id) };
    }
    // SAFETY: pass unhandled messages to the original procedure.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}
impl Pane {
    fn new() -> Option<Self> {
        // SAFETY: borrowed process module that registered HOST_CLASS.
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        // SAFETY: hidden non-interactive popup on our current UI thread.
        let hwnd = unsafe {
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
        let shared = SHARED.with(std::cell::Cell::get) && !PROTECT_NEW.with(std::cell::Cell::get);
        let pane = Self { hwnd, bounds: None, shared };
        // SAFETY: independent procedure with static lifetime, no callback state.
        if !unsafe { SetWindowSubclass(hwnd, Some(pane_proc), 1, 0) }.as_bool() {
            return None;
        }
        if !pane.affinity(shared) {
            return None;
        }
        let mask = empty_region()?;
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: BOOL(1),
            hRgnBlur: *mask,
            fTransitionOnMaximized: BOOL(0),
        };
        // SAFETY: DWM synchronously copies the mask before the owned region drops.
        unsafe { DwmEnableBlurBehindWindow(hwnd, &raw const bb) }.ok()?;
        let dark = BOOL(1);
        // SAFETY: DWM reads one 32-bit flag for this popup.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                4,
            )
        };
        let effect = DWMSBT_TRANSIENTWINDOW;
        // SAFETY: attribute is a 32-bit enum, copied during the call.
        unsafe {
            DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const effect).cast(), 4)
        }
        .ok()?;
        Some(pane)
    }

    fn affinity(&self, share: bool) -> bool {
        let desired = if share { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        // SAFETY: owned, top-level popup on our UI thread.
        if unsafe { SetWindowDisplayAffinity(self.hwnd, desired) }.is_err() {
            return false;
        }
        let mut actual = 0;
        // SAFETY: this live popup belongs to us and we provide a writable output.
        unsafe { GetWindowDisplayAffinity(self.hwnd, &raw mut actual) }.is_ok()
            && actual == desired.0
    }

    fn position(&mut self, overlay: HWND, origin: POINT, rect: [i32; 5]) -> bool {
        let [left, top, right, bottom, rad] = rect;
        // DWM samples the full rectangle even on windows with an HRGN.
        // Keep all four corners inside the rounded egui surface.
        let rad = rad.min((right - left) / 2).min((bottom - top) / 2);
        let inset = (rad.saturating_mul(3).saturating_add(9)) / 10;
        let (width, height) = (right - left - 2 * inset, bottom - top - 2 * inset);
        if width <= 0 || height <= 0 {
            return false;
        }
        let (left, top) = (left + inset, top + inset);
        let x = origin.x.saturating_add(left);
        let y = origin.y.saturating_add(top);
        let bounds = [x, y, width, height, rad];
        if self.bounds == Some(bounds) {
            return true;
        }
        if self.bounds.is_none_or(|[_, _, old_w, old_h, old_rad]| {
            (old_w, old_h, old_rad) != (width, height, rad)
        }) {
            let Some(mut mask) =
                widget_region(&[[0, 0, width, height, rad - inset]], POINT::default())
            else {
                return false;
            };
            // SAFETY: this pane owns its window, USER32 takes the region on success.
            if unsafe { SetWindowRgn(self.hwnd, Some(*mask), false) } == 0 {
                return false;
            }
            *mask = HRGN::default();
        }
        // SAFETY: always behind the input viewport, no mouse or keyboard activation.
        if unsafe {
            SetWindowPos(
                self.hwnd,
                Some(overlay),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS | SWP_SHOWWINDOW,
            )
        }
        .is_err()
        {
            return false;
        }
        self.bounds = Some(bounds);
        true
    }
}
pub(super) fn update(overlay: HWND, rects: &[[i32; 5]]) {
    let mut origin = POINT::default();
    // SAFETY: current viewport and writable physical point.
    if !unsafe { ClientToScreen(overlay, &raw mut origin) }.as_bool() {
        hide();
        return;
    }
    PANES.with(|cell| {
        let Ok(mut panes) = cell.try_borrow_mut() else { return };
        panes.truncate(rects.len());
        for (i, &r) in rects.iter().take(16).enumerate() {
            if i == panes.len() {
                let Some(pane) = Pane::new() else {
                    return;
                };
                panes.push(pane);
            }
            if !panes.get_mut(i).is_some_and(|p| p.position(overlay, origin, r)) {
                panes.truncate(i);
                break;
            }
        }
    });
}
// New popups start excluded until the matching monitor filter is confirmed.
pub(super) fn protect_new(protect: bool) {
    PROTECT_NEW.with(|f| f.set(protect));
}
pub(super) fn windows() -> Vec<HWND> {
    PANES.with(|c| c.borrow().iter().map(|p| p.hwnd).collect())
}

pub(super) fn share(share: bool) {
    SHARED.with(|flag| {
        PANES.with(|cell| {
            if let Ok(mut panes) = cell.try_borrow_mut() {
                flag.set(share);
                if !panes.iter_mut().all(|p| {
                    if p.shared == share {
                        return true;
                    }
                    if !p.affinity(share) {
                        return false;
                    }
                    p.shared = share;
                    true
                }) {
                    panes.clear();
                }
            }
        });
    });
}

pub(super) fn status() -> (usize, bool) {
    PANES.with(|cell| {
        let panes = cell.borrow();
        let valid = panes.iter().all(|p| {
            let expected = if p.shared { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
            let mut actual = 0;
            // SAFETY: each popup still belongs to this thread.
            visible(p.hwnd)
                && unsafe { GetWindowDisplayAffinity(p.hwnd, &raw mut actual) }.is_ok()
                && actual == expected.0
        });
        (panes.len(), valid)
    })
}

pub(super) fn hide() {
    let _ = SHARED.try_with(|flag| flag.set(false));
    let _ = PANES.try_with(|cell| {
        if let Ok(mut v) = cell.try_borrow_mut() {
            v.clear();
        }
    });
}
