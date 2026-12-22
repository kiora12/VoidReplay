//! Resolve a monitor capture's owner once per clip or recording. Window titles,
//! command lines and directory names are never used as labels.
use void_core::WindowHandle;

/// The capture worker and UI use the same shell and display-mode evidence.
/// A matching resolution alone does not establish exclusive ownership.
#[cfg(windows)]
pub(crate) fn exclusive_display(display: windows::Win32::Graphics::Gdi::HMONITOR) -> bool {
    use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    if display.is_invalid() {
        return false;
    }
    // SAFETY: the shell returns the notification state by value. No activation.
    if matches!(unsafe { SHQueryUserNotificationState() }, Ok(QUNS_RUNNING_D3D_FULL_SCREEN)) {
        return true;
    }
    display_sizes(display).is_some_and(|(live, saved)| live != saved)
}

#[cfg(windows)]
type DisplaySize = (i32, i32);

/// Live and saved dimensions in physical pixels. Never change either mode.
#[cfg(windows)]
pub(crate) fn display_sizes(
    display: windows::Win32::Graphics::Gdi::HMONITOR,
) -> Option<(DisplaySize, DisplaySize)> {
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_REGISTRY_SETTINGS, EnumDisplaySettingsW,
        GetMonitorInfoW, MONITORINFO, MONITORINFOEXW,
    };
    use windows::core::PCWSTR;
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = u32::try_from(size_of::<MONITORINFOEXW>()).unwrap_or_default();
    // SAFETY: the extended struct begins with MONITORINFO and advertises its full size.
    if !unsafe { GetMonitorInfoW(display, (&raw mut info).cast::<MONITORINFO>()) }.as_bool()
        || !info.szDevice.contains(&0)
    {
        return None;
    }
    let dimensions = |mode| {
        let mut dm =
            DEVMODEW { dmSize: u16::try_from(size_of::<DEVMODEW>()).ok()?, ..DEVMODEW::default() };
        // SAFETY: a terminated monitor name and a correctly sized local DEVMODEW.
        let read =
            unsafe { EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), mode, &raw mut dm) };
        (read.as_bool() && dm.dmPelsWidth > 0 && dm.dmPelsHeight > 0)
            .then_some((i32::try_from(dm.dmPelsWidth).ok()?, i32::try_from(dm.dmPelsHeight).ok()?))
    };
    Some((dimensions(ENUM_CURRENT_SETTINGS)?, dimensions(ENUM_REGISTRY_SETTINGS)?))
}

#[cfg(windows)]
#[must_use]
pub fn exclusive_game() -> bool {
    use windows::Win32::{
        Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow},
        UI::WindowsAndMessaging::GetForegroundWindow,
    };
    // SAFETY: synchronous read-only queries on borrowed USER32 handles.
    let foreground = unsafe { GetForegroundWindow() };
    // SAFETY: null and stale windows produce a null monitor, never a fallback display.
    let monitor = unsafe { MonitorFromWindow(foreground, MONITOR_DEFAULTTONULL) };
    exclusive_display(monitor)
}

#[cfg(not(windows))]
#[must_use]
pub const fn exclusive_game() -> bool {
    false
}

#[cfg(not(windows))]
#[must_use]
pub const fn application(_monitor: WindowHandle) -> Option<String> {
    None
}

#[cfg(windows)]
#[must_use]
pub fn application(monitor: WindowHandle) -> Option<String> {
    use windows::Win32::{
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow},
        },
        System::Threading::{
            OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            GW_HWNDNEXT, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
        },
    };
    use windows::core::{Owned, PWSTR};
    // SAFETY: returns a borrowed window handle, which may be null.
    let mut hwnd = unsafe { GetForegroundWindow() };
    // Walk past both the recorder (including its toast) and the dedicated
    // child UI (including its overlay, glass and panel), as well as other
    // non-activating tool windows. Bound traversal in case the z-order changes.
    for i in 0..64 {
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0;
        // SAFETY: the OS validates the window handle and writes the local PID.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
        if pid == 0 {
            return None;
        }
        if pid != std::process::id() && !crate::video::is_ui_process(pid) {
            // SAFETY: all window queries take a borrowed HWND and return by value.
            let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
            // SAFETY: stale HWND is handled by USER32.
            let iconic = unsafe { IsIconic(hwnd) }.as_bool();
            // SAFETY: no fallback to another display.
            let display = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) };
            // SAFETY: read-only style lookup.
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let tool = style & isize::try_from(WS_EX_TOOLWINDOW.0).ok()? != 0;
            if visible && !iconic && !tool && display.0 as usize == monitor.0 {
                let mut cloaked = 0_u32;
                // SAFETY: a DWORD is the specified type for DWMWA_CLOAKED.
                let _ = unsafe {
                    DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4)
                };
                if cloaked == 0 {
                    // SAFETY: requesting only the right to query the process image.
                    let handle =
                        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                            .ok()?;
                    // SAFETY: successful OpenProcess hands us one owned kernel handle.
                    let process = unsafe { Owned::new(handle) };
                    let mut path = [0_u16; 2048];
                    let mut len = u32::try_from(path.len()).ok()?;
                    // SAFETY: len is the capacity of this live UTF-16 buffer in units.
                    unsafe {
                        QueryFullProcessImageNameW(
                            *process,
                            PROCESS_NAME_FORMAT(0),
                            PWSTR(path.as_mut_ptr()),
                            &raw mut len,
                        )
                    }
                    .ok()?;
                    let path = path.get(..usize::try_from(len).ok()?)?;
                    let name =
                        String::from_utf16(path.rsplit(|c| *c == u16::from(b'\\')).next()?).ok()?;
                    return (!matches!(
                        name.to_ascii_lowercase().as_str(),
                        "explorer.exe"
                            | "shellexperiencehost.exe"
                            | "startmenuexperiencehost.exe"
                            | "searchhost.exe"
                            | "textinputhost.exe"
                            | "voidreplay.exe"
                            | "void-replay.exe"
                    ) && !name.is_empty())
                    .then_some(name);
                }
            }
            if i == 0 {
                return None;
            }
        }
        // SAFETY: traverses existing windows in z-order without modifying them.
        hwnd = unsafe { GetWindow(hwnd, GW_HWNDNEXT) }.ok()?;
    }
    None
}
