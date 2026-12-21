//! Follow the selected output across a video mode switch. A numeric HMONITOR
//! can be replaced during Alt+Tab. Never fall back to another/primary display.
use windows::{
    Graphics::SizeInt32,
    Win32::{
        Foundation::{POINT, RECT},
        Graphics::{
            Dxgi::IDXGIFactory1,
            Gdi::{
                ClientToScreen, DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, HMONITOR,
                MONITOR_DEFAULTTONULL, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
            },
        },
        UI::WindowsAndMessaging::{
            GetClassNameW, GetClientRect, GetDesktopWindow, GetForegroundWindow, GetShellWindow,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        },
    },
    core::PCWSTR,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Screen {
    pub(super) handle: HMONITOR,
    rect: RECT,
}

impl Screen {
    pub(super) const fn size(self) -> SizeInt32 {
        SizeInt32 {
            Width: self.rect.right - self.rect.left,
            Height: self.rect.bottom - self.rect.top,
        }
    }

    pub(super) fn fullscreen(self) -> bool {
        // SAFETY: borrowed handles queried only synchronously, no hooks.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid()
            // SAFETY: read-only comparisons against desktop/shell windows.
            || hwnd == unsafe { GetDesktopWindow() }
            // SAFETY: same as above.
            || hwnd == unsafe { GetShellWindow() }
            // SAFETY: a stale foreground handle simply fails these queries.
            || !unsafe { IsWindowVisible(hwnd) }.as_bool()
            // SAFETY: IsIconic only queries the supplied HWND.
            || unsafe { IsIconic(hwnd) }.as_bool()
            // SAFETY: do not infer fullscreen from a different monitor.
            || unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) } != self.handle
        {
            return false;
        }
        let mut class = [0_u16; 64];
        // SAFETY: bounded read of the foreground window class into local storage.
        let len = usize::try_from(unsafe { GetClassNameW(hwnd, &mut class) }).unwrap_or_default();
        let name = String::from_utf16_lossy(class.get(..len).unwrap_or_default());
        if matches!(name.as_str(), "WorkerW" | "Progman" | "Shell_TrayWnd") {
            return false;
        }
        let mut pid = 0;
        // SAFETY: pid is writable until the call returns.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
        if pid == 0 || pid == std::process::id() || super::is_ui_process(pid) {
            return false;
        }
        let mut client = RECT::default();
        let mut origin = POINT::default();
        // SAFETY: initialized output storage. Client bounds exclude maximized window chrome.
        if unsafe { GetClientRect(hwnd, &raw mut client) }.is_err()
            // SAFETY: translates client (0,0) in place.
            || !unsafe { ClientToScreen(hwnd, &raw mut origin) }.as_bool()
        {
            return false;
        }
        covers(self.rect, origin, client)
    }
}

const fn covers(screen: RECT, origin: POINT, client: RECT) -> bool {
    screen.left == origin.x
        && screen.top == origin.y
        && screen.right - screen.left == client.right
        && screen.bottom - screen.top == client.bottom
}

pub(super) struct Monitor {
    name: [u16; 32],
    path: Option<[u16; 128]>,
    original: HMONITOR,
}

fn information(handle: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = u32::try_from(size_of::<MONITORINFOEXW>()).ok()?;
    // SAFETY: MONITORINFOEXW contains MONITORINFO at offset zero, cbSize specifies the full size.
    unsafe { GetMonitorInfoW(handle, (&raw mut info).cast::<MONITORINFO>()) }
        .as_bool()
        .then_some(info)
}

fn device_path(name: &[u16; 32]) -> Option<[u16; 128]> {
    if !name.contains(&0) {
        return None;
    }
    let mut device = DISPLAY_DEVICEW {
        cb: u32::try_from(size_of::<DISPLAY_DEVICEW>()).ok()?,
        ..Default::default()
    };
    // SAFETY: null-terminated GDI name, live output buffer. Flag 1 requests the
    // monitor interface path, which survives display mode changes.
    if unsafe { EnumDisplayDevicesW(PCWSTR(name.as_ptr()), 0, &raw mut device, 1) }.as_bool()
        && device.DeviceID.first().is_some_and(|c| *c != 0)
    {
        Some(device.DeviceID)
    } else {
        None
    }
}

impl Monitor {
    pub(super) fn identify(handle: HMONITOR) -> Option<(Self, Screen)> {
        let info = information(handle)?;
        let name = info.szDevice;
        let screen = Screen { handle, rect: info.monitorInfo.rcMonitor };
        Some((Self { original: handle, name, path: device_path(&name) }, screen))
    }

    pub(super) fn current(&self, handle: HMONITOR) -> Option<Screen> {
        let info = information(handle)?;
        (info.szDevice == self.name).then_some(Screen { handle, rect: info.monitorInfo.rcMonitor })
    }

    pub(super) fn resolve(&self, factory: &IDXGIFactory1) -> Option<Screen> {
        for i in 0.. {
            // SAFETY: the live factory owns this enumeration snapshot.
            let card = unsafe { factory.EnumAdapters1(i) }.ok()?;
            for j in 0.. {
                // SAFETY: check the return value at the end of each adapter's list.
                let Ok(output) = (unsafe { card.EnumOutputs(j) }) else { break };
                // SAFETY: GetDesc returns a descriptor by value.
                let Ok(desc) = (unsafe { output.GetDesc() }) else { continue };
                if !desc.AttachedToDesktop.as_bool() || desc.DeviceName != self.name {
                    continue;
                }
                let verified = self.path.as_ref().map_or_else(
                    || desc.Monitor == self.original,
                    |path| device_path(&desc.DeviceName).as_ref() == Some(path),
                );
                if verified {
                    return self.current(desc.Monitor);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_client_bounds_on_the_selected_display_only() {
        let origin = POINT { x: -1280, y: 0 };
        let screen = RECT { left: -1280, top: 0, right: 0, bottom: 960 };
        let client = RECT { right: 1280, bottom: 960, ..Default::default() };
        assert!(covers(screen, origin, client));
        assert!(!covers(screen, POINT::default(), client));
        assert!(!covers(screen, origin, RECT { bottom: 920, ..client }));
        assert!(!covers(screen, origin, RECT { right: 1920, bottom: 1080, ..client }));
    }
}
