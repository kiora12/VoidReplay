//! DXGI can briefly publish the last desktop composition or an obsolete
//! swap-chain image during a fullscreen transition. Do not encode those
//! frames. Keep the clock, microphone, audio, NVENC/AMF and replay ring alive.
use super::{AtomicBool, HMONITOR, HWND, Mutex, Ordering, Owner, Source, WindowHandle, input};
use crate::desktop::{FullscreenOrigin, fullscreen_origin, now};
use windows::Win32::{
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic, IsWindowVisible},
};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static GUARD: Mutex<Option<Guard>> = Mutex::new(None);

// These are QPC microseconds, like the frame timestamps. They cap the wait
// if the UI is terminated, a native dialog stays open or the user switches away.
const RETURN_US: i64 = 1_200_000;
const OPEN_US: i64 = 2_000_000;

struct Guard {
    renderer: u32,
    viewport: Option<(WindowHandle, Owner)>,
    origin: FullscreenOrigin,
    monitor: usize,
    source_size: (i32, i32),
    started: i64,
    visible_since: Option<i64>,
    lost_since: Option<i64>,
    finished: Option<i64>,
    resume: Recovery,
}

/// On a cold start the renderer has no viewport yet. Arm before the
/// compositor can change the resolution or expose a previous desktop.
pub(in crate::video) fn reserve(pid: u32, origin: FullscreenOrigin) -> bool {
    if !super::is_ui_process(pid) || fullscreen_origin() != Some(origin) {
        return false;
    }
    // SAFETY: verified foreground window and no default to another monitor.
    let monitor = unsafe { MonitorFromWindow(HWND(origin.0 as *mut _), MONITOR_DEFAULTTONULL) };
    let mut info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or_default(),
        ..Default::default()
    };
    if monitor.is_invalid()
        // SAFETY: info is writable and advertises the exact size of MONITORINFO.
        || !unsafe { GetMonitorInfoW(monitor, &raw mut info) }.as_bool()
    {
        return false;
    }
    let r = info.rcMonitor;
    let Ok(mut slot) = GUARD.lock() else { return false };
    *slot = Some(Guard {
        renderer: pid,
        viewport: None,
        origin,
        monitor: monitor.0 as usize,
        source_size: (r.right - r.left, r.bottom - r.top),
        started: now(),
        visible_since: None,
        lost_since: None,
        finished: None,
        resume: Recovery::default(),
    });
    ACTIVE.store(true, Ordering::Release);
    true
}

pub(in crate::video) fn begin(
    viewport: WindowHandle,
    pid: u32,
    origin: FullscreenOrigin,
    reserved: bool,
) -> bool {
    let Some(owner) = Owner::of(viewport) else { return false };
    if owner.pid != pid || !super::is_ui_process(pid) || (!reserved && !reserve(pid, origin)) {
        return false;
    }
    let game = HWND(origin.0 as *mut _);
    // SAFETY: read-only snapshots of the game which owned the foreground
    // when the request was made. It can lose focus while DXGI switches mode.
    let active = unsafe { GetForegroundWindow() };
    if (!active.is_invalid() && active != game)
        || Owner::of(WindowHandle(origin.0)) != Some(Owner { pid: origin.1, thread: origin.2 })
        // SAFETY: the handle just revalidated above is borrowed from USER32.
        || !unsafe { IsWindowVisible(game) }.as_bool()
        // SAFETY: another read-only snapshot of that same HWND.
        || unsafe { IsIconic(game) }.as_bool()
    {
        return false;
    }
    let Ok(mut slot) = GUARD.lock() else { return false };
    let Some(guard) = slot.as_mut() else { return false };
    guard.attach(viewport, owner, origin, now())
}

pub(in crate::video) fn finish() {
    if let Ok(mut slot) = GUARD.lock()
        && let Some(guard) = slot.as_mut()
    {
        guard.finished.get_or_insert_with(now);
    }
}

#[derive(PartialEq, Eq, Debug)]
enum Decision {
    Skip,
    Include,
    Done,
}

/// A returning fullscreen swap chain can publish the last pre-overlay image
/// with a *new* timestamp, then pause again. A short run of regular presents
/// is a stronger signal than the first frame with the original dimensions.
#[derive(Default)]
struct Recovery {
    burst: Option<(i64, i64)>,
}

impl Recovery {
    fn regular(&mut self, pts: i64) -> bool {
        let first = self
            .burst
            .filter(|&(_, last)| (1..=50_000).contains(&pts.saturating_sub(last)))
            .map_or(pts, |(first, _)| first);
        self.burst = Some((first, pts));
        pts.saturating_sub(first) >= 60_000
    }
}

impl Guard {
    fn attach(
        &mut self,
        window: WindowHandle,
        owner: Owner,
        origin: FullscreenOrigin,
        time: i64,
    ) -> bool {
        if self.renderer != owner.pid
            || self.origin != origin
            || self.viewport.is_some()
            || self.finished.is_some()
            || time.saturating_sub(self.started) >= OPEN_US
        {
            return false;
        }
        self.viewport = Some((window, owner));
        true
    }

    fn decision(&mut self, pts: i64, time: i64, showing: bool, original: bool) -> Decision {
        if let Some(end) = self.finished {
            // Discard any frames still queued from BEFORE the renderer released
            // its windows, even when they arrive on a replacement WGC session.
            if time.saturating_sub(end) >= RETURN_US {
                return Decision::Done;
            }
            if pts < end || !original {
                self.resume = Recovery::default();
            } else if self.resume.regular(pts) {
                return Decision::Done;
            }
            return Decision::Skip;
        }
        if pts < self.started {
            return Decision::Include;
        }
        if showing {
            if self.lost_since.take().is_some() {
                self.visible_since = None;
            }
            let since = *self.visible_since.get_or_insert(time);
            if pts >= since {
                return Decision::Include;
            }
        } else {
            // The renderer may stop responding before it can report completion.
            // Also covers composited games that retain focus throughout.
            // Start the exit timeout at the first observed loss, never at
            // the last visible frame. A still game can stop presenting for
            // minutes, then deliver a stale desktop frame on the first tick.
            let (since, limit) = if self.visible_since.is_some() {
                (*self.lost_since.get_or_insert(time), RETURN_US)
            } else {
                (self.started, OPEN_US)
            };
            if time.saturating_sub(since) >= limit {
                return Decision::Done;
            }
        }
        Decision::Skip
    }
}

pub(super) fn accepts(source: &Source, display: HMONITOR, frame: &input::Frame<'_>) -> bool {
    if !ACTIVE.load(Ordering::Acquire) {
        return true;
    }
    // Only the short-lived fullscreen overlay incurs any of these queries.
    // Never wait for a UI message or a renderer while holding a GPU surface.
    let Ok(mut slot) = GUARD.try_lock() else { return false };
    let Some(guard) = slot.as_mut() else { return true };
    let (size, pts) = frame.timing();
    let time = now();
    let same_source = if source.monitor {
        source.hwnd == guard.monitor || display.0 as usize == guard.monitor
    } else {
        source.hwnd == guard.origin.0 && source.pid == guard.origin.1
    };
    if !same_source {
        if guard.finished.is_some() {
            *slot = None;
            ACTIVE.store(false, Ordering::Release);
        }
        return true;
    }
    // SAFETY: only synchronous snapshots. Never change the capture target.
    let active = unsafe { GetForegroundWindow() };
    let showing = guard.viewport.is_some_and(|(window, owner)| {
        let viewport = HWND(window.0 as *mut _);
        active == viewport
            && Owner::of(window) == Some(owner)
            // SAFETY: the guarded renderer's own, revalidated top-level window.
            && unsafe { IsWindowVisible(viewport) }.as_bool()
    });
    let original = active.0 as usize == guard.origin.0
        && (!source.monitor || (size.Width, size.Height) == guard.source_size);
    match guard.decision(pts, time, showing, original) {
        Decision::Done => {
            *slot = None;
            ACTIVE.store(false, Ordering::Release);
            true
        }
        Decision::Include => true,
        Decision::Skip => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Guard {
        Guard {
            renderer: 8,
            viewport: Some((WindowHandle(99), Owner { thread: 4, pid: 8 })),
            origin: (12, 22, 33),
            monitor: 10,
            source_size: (1440, 1080),
            started: 10_000_000,
            visible_since: None,
            lost_since: None,
            finished: None,
            resume: Recovery::default(),
        }
    }

    #[test]
    fn no_desktop_or_delayed_old_image_crosses_either_boundary() {
        let mut gate = example();
        assert_eq!(gate.decision(9_999_999, 10_000_010, false, true), Decision::Include);
        assert_eq!(gate.decision(10_400_000, 10_410_000, false, false), Decision::Skip);
        assert_eq!(gate.decision(10_410_000, 10_500_000, true, false), Decision::Skip);
        assert_eq!(gate.decision(10_501_000, 10_510_000, true, false), Decision::Include);
        assert_eq!(gate.decision(21_000_000, 21_010_000, false, true), Decision::Skip);
        gate.finished = Some(21_100_000);
        assert_eq!(gate.decision(21_090_000, 21_110_000, false, true), Decision::Skip);
        assert_eq!(gate.decision(21_140_000, 21_160_000, false, false), Decision::Skip);
        assert_eq!(gate.decision(21_220_000, 21_240_000, false, true), Decision::Skip);
        assert_eq!(gate.decision(21_250_000, 21_255_000, false, true), Decision::Skip);
        assert_eq!(gate.decision(21_280_000, 21_290_000, false, true), Decision::Done);
    }

    #[test]
    fn reservation_can_only_be_attached_once_by_the_original_renderer_and_game() {
        let mut gate = example();
        gate.viewport = None;
        let owner = Owner { thread: 4, pid: 8 };
        let window = WindowHandle(99);
        let origin = gate.origin;
        let time = gate.started + 500_000;
        assert!(!gate.attach(window, Owner { pid: 9, ..owner }, origin, time));
        assert!(!gate.attach(window, owner, (origin.0, origin.1, 2), time));
        assert!(!gate.attach(window, owner, origin, gate.started + OPEN_US));
        assert!(gate.attach(window, owner, origin, time));
        assert!(!gate.attach(window, owner, origin, time));
        gate.viewport = None;
        gate.finished = Some(time);
        assert!(!gate.attach(window, owner, origin, time));
    }

    #[test]
    fn isolated_old_surface_and_burst_after_close_do_not_reopen_the_ring() {
        let mut gate = example();
        let end = 11_000_000;
        gate.finished = Some(end);
        // Reproduced on a 240 Hz output, including three stale presents
        // followed by half a second with no new frames.
        for t in [0, 8_300, 33_300, 524_900, 541_500, 558_200, 574_900] {
            assert_eq!(gate.decision(end + t, end + t + 1_200, false, true), Decision::Skip);
        }
        assert_eq!(gate.decision(end + 591_500, end + 592_700, false, true), Decision::Done);
    }

    #[test]
    fn a_resolution_change_or_lost_focus_breaks_the_return_sequence() {
        let mut gate = example();
        let end = 11_000_000;
        gate.finished = Some(end);
        for (t, ok) in [(0, true), (30_000, true), (45_000, false), (70_000, true), (95_000, true)]
        {
            assert_eq!(gate.decision(end + t, end + t, false, ok), Decision::Skip);
        }
        assert_eq!(gate.decision(end + RETURN_US, end + RETURN_US, false, false), Decision::Done);
    }

    #[test]
    fn focus_retained_or_deliberate_alt_tab_cannot_stall_capture() {
        let mut gate = example();
        assert_eq!(gate.decision(13_000_000, 13_010_000, false, true), Decision::Done);
        gate.finished = Some(13_100_000);
        assert_eq!(gate.decision(15_000_000, 15_010_000, false, false), Decision::Done);
    }

    #[test]
    fn missing_renderer_ack_cannot_block_the_replay_after_a_long_open_session() {
        let mut gate = example();
        assert_eq!(gate.decision(10_041_000, 10_042_000, true, false), Decision::Skip);
        assert_eq!(gate.decision(210_000_000, 210_010_000, true, false), Decision::Include);
        assert_eq!(gate.decision(210_150_000, 210_160_000, false, true), Decision::Skip);
        assert_eq!(gate.decision(211_210_000, 211_220_000, false, true), Decision::Skip);
        assert_eq!(gate.decision(211_360_000, 211_370_000, false, true), Decision::Done);
        let mut hidden = example();
        assert_eq!(hidden.decision(11_900_000, 11_910_000, false, false), Decision::Skip);
        assert_eq!(hidden.decision(12_050_000, 12_055_000, false, false), Decision::Done);
    }
}
