//! Conservative game selection from a fresh `desktop::sources()` snapshot.
//! Window titles, fullscreen state and foreground status are never evidence.
use void_core::Source;
use void_core::games::{Detection, GameProfile};

#[cfg(test)]
fn recognized(path: &str, executable: &str, class: &str) -> bool {
    recognized_with_policy(path, executable, class, Detection::Default)
}

#[cfg(any(windows, test))]
fn recognized_with_policy(path: &str, executable: &str, class: &str, policy: Detection) -> bool {
    if policy == Detection::Exclude {
        return false;
    }
    let path = path.replace('/', "\\").to_ascii_lowercase();
    let Some((folder, exe)) = path.rsplit_once('\\') else { return false };
    let Some(stem) = exe.strip_suffix(".exe") else { return false };
    if !matches!(path.as_bytes(), [b'a'..=b'z', b':', b'\\', ..])
        || !exe.eq_ignore_ascii_case(executable)
        || stem.is_empty()
        || class.is_empty()
    {
        return false;
    }

    let class = class.to_ascii_lowercase();
    if class.starts_with("chrome_")
        || class.starts_with("mozilla")
        || matches!(
            class.as_str(),
            "cabinetwclass"
                | "progman"
                | "workerw"
                | "shell_traywnd"
                | "taskmanagerwindow"
                | "applicationframewindow"
                | "#32770"
                | "consolewindowclass"
        )
        || matches!(
            exe,
            "chrome.exe"
                | "msedge.exe"
                | "firefox.exe"
                | "zen.exe"
                | "brave.exe"
                | "opera.exe"
                | "vivaldi.exe"
                | "browser.exe"
                | "explorer.exe"
                | "taskmgr.exe"
                | "steam.exe"
                | "steamwebhelper.exe"
                | "epicwebhelper.exe"
                | "unity.exe"
                | "unrealeditor.exe"
                | "ue4editor.exe"
                | "blender.exe"
                | "obs64.exe"
                | "obs32.exe"
                | "wallpaper32.exe"
                | "wallpaper64.exe"
                | "voidreplay.exe"
                | "void-replay.exe"
        )
        || ["launcher", "discord", "overlay", "crash", "anticheat", "updater", "helper", "editor"]
            .iter()
            .any(|token| exe.contains(token))
        || folder.contains("\\windows\\")
        || folder.contains("\\wallpaper_engine\\")
    {
        return false;
    }

    if policy == Detection::Include
        || matches!(exe, "deadlock.exe" | "cs2.exe" | "osu!.exe" | "osu.exe")
    {
        return true;
    }
    let store = folder.contains("\\steamapps\\common\\") || folder.contains("\\epic games\\");
    match class.as_str() {
        "unitywndclass" => {
            // Standalone builds outside libraries carry the matching data directory.
            let dir = std::path::Path::new(folder);
            store
                || (dir.join(format!("{stem}_Data")).is_dir()
                    && dir.join("UnityPlayer.dll").is_file())
        }
        "unrealwindow" => {
            folder.ends_with("\\binaries\\win64") || folder.ends_with("\\binaries\\win32")
        }
        "sdl_app" | "sdl3_app" | "glfw30" | "valve001" | "gamewindowclass" => store,
        _ => false,
    }
}

/// Recheck ownership and visibility before passing an automatic choice to the recorder.
#[cfg(windows)]
#[must_use]
pub fn is_game(source: &Source) -> bool {
    is_eligible(source, Detection::Default)
}

#[cfg(windows)]
fn is_eligible(source: &Source, policy: Detection) -> bool {
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow},
        },
        UI::WindowsAndMessaging::{
            GetClassNameW, GetClientRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        },
    };

    if source.monitor || source.hwnd == 0 || source.pid == 0 || source.path.is_empty() {
        return false;
    }
    let hwnd = HWND(source.hwnd as *mut _);
    // SAFETY: only query the borrowed top-level window enumerated by desktop::sources.
    if !unsafe { IsWindowVisible(hwnd) }.as_bool()
        // SAFETY: query only, including for a window minimized since enumeration.
        || unsafe { IsIconic(hwnd) }.as_bool()
        // SAFETY: offscreen windows have no intersecting monitor.
        || unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }.is_invalid()
    {
        return false;
    }
    let mut name = [0_u16; 256];
    // SAFETY: GetClassNameW is bounded by the local writable slice.
    let len = unsafe { GetClassNameW(hwnd, &mut name) };
    let Some(class) = usize::try_from(len).ok().and_then(|n| name.get(..n)) else {
        return false;
    };
    if !recognized_with_policy(&source.path, &source.exe, &String::from_utf16_lossy(class), policy)
    {
        return false;
    }
    let mut pid = 0;
    let mut rect = RECT::default();
    let mut cloaked = 0_u32;
    // SAFETY: DWMWA_CLOAKED expects an initialized, writable DWORD.
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4) }.is_ok()
        && cloaked == 0
        // SAFETY: USER32 writes a RECT to our local buffer.
        && unsafe { GetClientRect(hwnd, &raw mut rect) }.is_ok()
        && rect.right >= 320 && rect.bottom >= 180
        // SAFETY: reject a stale HWND before returning this source.
        && unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) } != 0
        && pid == source.pid
}

#[cfg(not(windows))]
#[must_use]
pub const fn is_game(_source: &Source) -> bool {
    false
}

#[cfg(not(windows))]
const fn is_eligible(_: &Source, _: Detection) -> bool {
    false
}

fn choose(
    sources: &[Source],
    active: usize,
    eligible: impl Fn(&Source) -> bool,
) -> Option<&Source> {
    let mut games = sources.iter().filter(|s| eligible(s));
    let first = games.next()?;
    if first.hwnd == active {
        return Some(first);
    }
    let Some(second) = games.next() else { return Some(first) };
    std::iter::once(second).chain(games).find(|s| s.hwnd == active)
}

/// Prefer the active game. With another application in focus a single
/// eligible game is unambiguous. Never choose by enumeration order.
#[must_use]
pub fn detect(sources: &[Source]) -> Option<&Source> {
    detect_with_profiles(sources, &[])
}

#[must_use]
pub fn detect_with_profiles<'a>(
    sources: &'a [Source],
    profiles: &[GameProfile],
) -> Option<&'a Source> {
    #[cfg(windows)]
    // SAFETY: read the borrowed foreground handle without affecting focus.
    let active =
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as usize;
    #[cfg(not(windows))]
    let active = 0;
    choose(sources, active, |s| is_eligible(s, GameProfile::policy(profiles, &s.path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_game_rules_keep_desktop_apps_out() {
        assert!(recognized_with_policy(
            r"D:\Sim\pilot.exe",
            "pilot.exe",
            "MyGame",
            Detection::Include
        ));
        assert!(!recognized_with_policy(
            r"D:\Steam\cs2.exe",
            "cs2.exe",
            "SDL_app",
            Detection::Exclude
        ));
        assert!(!recognized_with_policy(
            r"D:\Other\browser.exe",
            "browser.exe",
            "MyGame",
            Detection::Include
        ));
        assert!(!recognized_with_policy(
            r"D:\Other\app.exe",
            "app.exe",
            "Chrome_WidgetWin_1",
            Detection::Include
        ));
    }

    #[test]
    fn game_class_and_library_are_independent_signals() {
        for (path, exe, class) in [
            (r"D:\Games\Deadlock.exe", "deadlock.exe", "SDL_app"),
            (r"D:\Games\CS2.exe", "cs2.exe", "SDL3_app"),
            (r"C:\local\osu!\osu!.exe", "osu!.exe", "WindowsForms10.Window"),
            (r"G:\SteamApps\Common\Title\Title.exe", "Title.exe", "UnityWndClass"),
            (r"D:\Epic Games\Arcade\Arcade.exe", "Arcade.exe", "SDL_app"),
            (
                r"D:\Foo\Binaries\Win64\Foo-Win64-Shipping.exe",
                "Foo-Win64-Shipping.exe",
                "UnrealWindow",
            ),
        ] {
            assert!(recognized(path, exe, class));
        }
    }

    #[test]
    fn reject_utilities_even_if_installed_next_to_games() {
        for exe in [
            "explorer.exe",
            "taskmgr.exe",
            "DiscordCanary.exe",
            "EpicGamesLauncher.exe",
            "steamwebhelper.exe",
            "Zen.exe",
            "chrome.exe",
            "CrashReportClient.exe",
            "UnrealEditor.exe",
            "VoidReplay.exe",
        ] {
            assert!(!recognized(&format!(r"D:\SteamApps\Common\Foo\{exe}"), exe, "SDL_app"));
        }
        assert!(!recognized(r"C:\Games\cs2.exe", "cs2.exe", "Chrome_WidgetWin_1"));
        assert!(!recognized(r"D:\SteamApps\Common\Foo\Foo.exe", "Foo.exe", "Other"));
        assert!(!recognized(r"D:\foo.exe", "cs2.exe", "SDL_app"));
        assert!(!recognized("", "osu!.exe", "SDL_app"));
    }

    #[test]
    fn never_guess_between_background_games_or_use_the_window_title() {
        let window = |hwnd| Source {
            id: String::new(),
            pid: 1,
            name: "Counter-Strike 2".into(),
            monitor: false,
            exe: String::new(),
            path: String::new(),
            hwnd,
        };
        let list = [window(1), window(2), window(3)];
        assert!(detect(&list).is_none());
        assert!(choose(&list, 1, |s| s.hwnd > 1).is_none());
        assert_eq!(choose(&list, 1, |s| s.hwnd == 3).map(|s| s.hwnd), Some(3));
        assert_eq!(choose(&list, 3, |_| true).map(|s| s.hwnd), Some(3));
        assert_eq!(choose(&list, 1, |_| true).map(|s| s.hwnd), Some(1));
    }
}
