//! Follow the selected output across a video mode switch. A numeric HMONITOR
//! can be replaced during Alt+Tab. Never fall back to another/primary display.
use windows::{
    Graphics::SizeInt32,
    Win32::{
        Foundation::{POINT, RECT},
        Graphics::{
            Dxgi::IDXGIFactory1,
            Gdi::{
                ClientToScreen, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW,
                GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MONITORINFOEXW,
                MonitorFromWindow,
            },
        },
        UI::WindowsAndMessaging::{
            EDD_GET_DEVICE_INTERFACE_NAME, GetClassNameW, GetClientRect, GetDesktopWindow,
            GetForegroundWindow, GetShellWindow, GetWindowThreadProcessId, IsIconic,
            IsWindowVisible,
        },
    },
    core::PCWSTR,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Screen {
    pub(super) handle: HMONITOR,
    rect: RECT,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Presentation {
    #[default]
    Desktop,
    Borderless,
    Exclusive,
}

impl Screen {
    pub(super) const fn size(self) -> SizeInt32 {
        SizeInt32 {
            Width: self.rect.right - self.rect.left,
            Height: self.rect.bottom - self.rect.top,
        }
    }

    pub(super) fn presentation(self) -> Presentation {
        if !self.fullscreen() {
            Presentation::Desktop
        } else if crate::foreground::exclusive_display(self.handle) {
            Presentation::Exclusive
        } else {
            Presentation::Borderless
        }
    }

    fn fullscreen(self) -> bool {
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
    // Keep this consistent with passive overlay activation. A game can
    // overscan the display by a few pixels during resolution changes.
    origin.x <= screen.left
        && origin.y <= screen.top
        && origin.x.saturating_add(client.right) >= screen.right
        && origin.y.saturating_add(client.bottom) >= screen.bottom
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

fn display_device(name: &[u16; 32], index: u32) -> Option<DISPLAY_DEVICEW> {
    if name.first() == Some(&0) || !name.contains(&0) {
        return None;
    }
    let mut device = DISPLAY_DEVICEW {
        cb: u32::try_from(size_of::<DISPLAY_DEVICEW>()).ok()?,
        ..Default::default()
    };
    // SAFETY: null-terminated GDI name, live output buffer. The flag requests the
    // monitor interface path, which survives display mode changes.
    unsafe {
        EnumDisplayDevicesW(
            PCWSTR(name.as_ptr()),
            index,
            &raw mut device,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
    }
    .as_bool()
    .then_some(device)
}

fn device_path(name: &[u16; 32]) -> Option<[u16; 128]> {
    let path = display_device(name, 0)?.DeviceID;
    path.first().is_some_and(|c| *c != 0).then_some(path)
}

pub(super) fn identity(handle: HMONITOR) -> Option<String> {
    let name = information(handle)?.szDevice;
    // A mirrored GDI output may represent several active physical monitors.
    // It is unsafe to choose one by index when restoring after a reboot.
    let mut active = (0_u32..)
        .map_while(|index| display_device(&name, index))
        .filter(|device| device.StateFlags.contains(DISPLAY_DEVICE_ACTIVE));
    let path = active.next()?.DeviceID;
    if active.next().is_some() || information(handle)?.szDevice != name {
        return None;
    }
    let end = path.iter().position(|&unit| unit == 0)?;
    let mut id = String::from_utf16(path.get(..end)?).ok()?;
    id.make_ascii_lowercase();
    id.starts_with(r"\\?\display#").then_some(id)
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
    #[ignore = "requires a connected monitor with a unique device interface"]
    fn connected_monitor_identity() -> Result<(), &'static str> {
        let display = crate::desktop::sources()
            .into_iter()
            .find(|source| source.monitor)
            .ok_or("No connected monitor")?;
        let handle = display.window_handle();
        let key = super::super::monitor_identity(handle).ok_or("No unique monitor interface")?;
        // Never print a device path, even on assertion failure.
        assert!(super::super::monitor_identity(handle).is_some_and(|id| id == key));
        println!("m:{}", handle.0);
        Ok(())
    }

    #[test]
    fn client_must_cover_the_selected_display_even_on_negative_coordinates() {
        let origin = POINT { x: -1280, y: 0 };
        let screen = RECT { left: -1280, top: 0, right: 0, bottom: 960 };
        let client = RECT { right: 1280, bottom: 960, ..Default::default() };
        assert!(covers(screen, origin, client));
        assert!(!covers(screen, POINT::default(), client));
        assert!(!covers(screen, origin, RECT { bottom: 920, ..client }));
        let overscan = POINT { x: -1281, y: -1 };
        assert!(covers(screen, overscan, RECT { right: 1282, bottom: 962, ..client }));
        assert!(!covers(screen, overscan, client));
        assert!(!covers(screen, POINT { x: -1279, y: 0 }, RECT { right: 1920, ..client }));
    }
}
