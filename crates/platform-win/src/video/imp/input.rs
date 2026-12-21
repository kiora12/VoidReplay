//! Exactly one active capture API. Neither the encoder nor the replay buffer
//! depends on a particular session, HMONITOR generation or source dimensions.
use super::{
    CaptureEvent, FrameClock, GraphicsCaptureItem, HMONITOR, HWND, IDXGIFactory1,
    IGraphicsCaptureItemInterop, Pipeline, PlatformError, SizeInt32, WorkerSink,
    duplication::{DesktopFrame, Duplication},
    wgc,
};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};

pub(super) enum Input {
    Windows(Box<wgc::Reader>),
    Exclusive(Duplication),
}

pub(super) fn monitor_item(
    interop: &IGraphicsCaptureItemInterop,
    handle: HMONITOR,
) -> Result<GraphicsCaptureItem, PlatformError> {
    // SAFETY: only the output resolved from the user's monitor selection.
    unsafe { interop.CreateForMonitor(handle) }
        .map_err(|e| PlatformError::Win32 { action: "CreateForMonitor", detail: e.to_string() })
}

/// Only used for a user-selected monitor. A passive UI over a fullscreen game
/// must not force a return to WGC, which can keep delivering the last desktop
/// image with fresh timestamps. The sharing barrier in `retire()` still applies.
#[derive(Default)]
pub(super) struct DesktopMode {
    retry_at: u64,
    last_image: u64,
    next_probe: u64,
}

impl DesktopMode {
    pub(super) fn prefer_dxgi(&mut self, fullscreen: bool, now: u64) -> bool {
        if !fullscreen {
            *self = Self::default();
        }
        fullscreen && now >= self.retry_at
    }

    pub(super) const fn unavailable(&mut self, now: u64) {
        self.retry_at = now.saturating_add(5_000);
    }

    pub(super) const fn lost(&mut self, now: u64) {
        self.retry_at = now.saturating_add(700);
    }

    pub(super) const fn arm(&mut self, now: u64) {
        self.last_image = now;
    }

    /// A timeout or pointer-only notification is normal. Reopen duplication
    /// only after sustained silence with recent input, and keep a cooldown
    /// across restarts in case the game is genuinely paused on a still menu.
    pub(super) fn stalled(&mut self, now: u64, idle_ms: impl FnOnce() -> Option<u32>) -> bool {
        if now < self.next_probe
            || now.saturating_sub(self.last_image) < 2_000
            || idle_ms().is_none_or(|idle| idle >= 1_000)
        {
            return false;
        }
        self.next_probe = now.saturating_add(15_000);
        true
    }
}

// The recorder must not reuse a confirmation issued by a previous WGC session.
// Drain any outstanding opt-in to sharing before reading from another session.
fn protected(request: &super::FilterRequest) -> bool {
    request.windows.iter().zip(request.owners.iter()).all(|(&window, &owner)| {
        if super::Owner::of(window) != Some(owner) {
            return true;
        }
        let mut affinity = 0;
        // SAFETY: read back an owned UI window's display policy, never change the
        // policy of the game. If readback fails, no new source will be used.
        unsafe { GetWindowDisplayAffinity(HWND(window.0 as *mut _), &raw mut affinity) }.is_ok()
            && affinity == WDA_EXCLUDEFROMCAPTURE.0
    })
}

impl Input {
    pub(super) fn retire(self, sink: &WorkerSink) -> Result<(), PlatformError> {
        if let Self::Windows(reader) = self {
            let shared = reader.filter.confirmed.clone();
            drop(reader);
            if !shared.windows.is_empty() {
                sink.emit_event(CaptureEvent::OverlayFilter(0));
                let reply = super::super::revoke_overlay()?;
                let deadline = Instant::now() + Duration::from_secs(4);
                while !reply.load(std::sync::atomic::Ordering::Acquire) || !protected(&shared) {
                    if sink.is_stopped() {
                        return Ok(());
                    }
                    if Instant::now() >= deadline {
                        return Err(PlatformError::msg(
                            "Не удалось защитить окна VOID после смены режима экрана.",
                        ));
                    }
                    thread::sleep(Duration::from_millis(12));
                }
                // SAFETY: flush already requested policy changes before acquiring a new frame.
                unsafe { super::DwmFlush() }.map_err(|e| PlatformError::Win32 {
                    action: "DwmFlush",
                    detail: e.to_string(),
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn windows(
        item: GraphicsCaptureItem,
        pipeline: &Pipeline,
        sink: &WorkerSink,
    ) -> Result<Self, PlatformError> {
        wgc::Reader::start(item, &pipeline.wgc_device, pipeline.converter.fps, sink)
            .map(Box::new)
            .map(Self::Windows)
    }

    pub(super) fn monitor(
        screen: super::monitor::Screen,
        fullscreen: bool,
        interop: &IGraphicsCaptureItemInterop,
        factory: &IDXGIFactory1,
        pipeline: &Pipeline,
        sink: &WorkerSink,
    ) -> Result<Self, PlatformError> {
        if fullscreen {
            match Duplication::open(&pipeline.gpu.device, factory, screen.handle) {
                Ok(reader) => {
                    let size = screen.size();
                    sink.emit_event(CaptureEvent::Log(format!(
                        "DXGI · полноэкранный захват · {}×{}",
                        size.Width, size.Height
                    )));
                    return Ok(Self::Exclusive(reader));
                }
                Err(error) => sink.emit_event(CaptureEvent::Log(format!(
                    "DXGI недоступен · {error} · возврат к WGC"
                ))),
            }
        }
        Self::windows(monitor_item(interop, screen.handle)?, pipeline, sink)
    }

    pub(super) fn closed(&self) -> bool {
        matches!(self, Self::Windows(reader) if reader.closed())
    }
    pub(super) const fn desktop(&self) -> bool {
        matches!(self, Self::Exclusive(_))
    }

    pub(super) fn next(
        &mut self,
        pipeline: &Pipeline,
        monitor: bool,
        sink: &WorkerSink,
    ) -> Result<Option<Frame<'_>>, PlatformError> {
        match self {
            Self::Windows(reader) => {
                let Some(frame) = reader.next(&pipeline.wgc_device, monitor, sink)? else {
                    return Ok(None);
                };
                Ok(Some(Frame::Windows(frame, reader.size)))
            }
            Self::Exclusive(reader) => reader.acquire(45).map(|opt| opt.map(Frame::Desktop)),
        }
    }
}

pub(super) enum Frame<'a> {
    Windows(wgc::Frame, SizeInt32),
    Desktop(DesktopFrame<'a>),
}
impl Frame<'_> {
    pub(super) fn convert(
        &self,
        pipeline: &mut Pipeline,
        clock: &FrameClock,
        sink: &WorkerSink,
    ) -> Result<Option<(usize, i64)>, PlatformError> {
        let (size, pts_us) = match self {
            Self::Windows(frame, size) => (*size, frame.timestamp()),
            Self::Desktop(frame) => (frame.size, frame.pts_us),
        };
        if !clock.ready(pts_us) {
            return Ok(None);
        }
        let mut available =
            pipeline.converter.acquire_output(&pipeline.gpu, &mut pipeline.encoder, size)?;
        if available.is_none() {
            // Do not wait on the real-time thread. Poll once in case the codec
            // has released delayed frames since the previous submission.
            pipeline.encoder.receive(&mut |pkt| {
                sink.emit_packet(
                    super::TrackId::Video,
                    pkt.pts_us,
                    pkt.duration_us,
                    pkt.is_idr,
                    pkt.data,
                );
            })?;
            available =
                pipeline.converter.acquire_output(&pipeline.gpu, &mut pipeline.encoder, size)?;
        }
        let Some(slot) = available else {
            sink.emit_event(CaptureEvent::VideoDrops(1));
            return Ok(None);
        };
        let gpu = &pipeline.gpu;
        match self {
            Self::Windows(frame, _) => pipeline.converter.convert(gpu, &frame.texture()?, slot)?,
            Self::Desktop(frame) => pipeline.converter.convert(gpu, &frame.texture, slot)?,
        }
        Ok(Some((slot, pts_us)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fullscreen_monitor_prefers_dxgi_until_alt_tab_or_backend_failure() {
        let mut mode = DesktopMode::default();
        assert!(!mode.prefer_dxgi(false, 0));
        assert!(mode.prefer_dxgi(true, 180));
        mode.lost(200);
        assert!(!mode.prefer_dxgi(true, 899));
        assert!(mode.prefer_dxgi(true, 900));
        mode.unavailable(950);
        assert!(!mode.prefer_dxgi(true, 5_949));
        assert!(mode.prefer_dxgi(true, 5_950));
        mode.unavailable(6_000);
        assert!(!mode.prefer_dxgi(false, 6_050));
        assert!(mode.prefer_dxgi(true, 6_100));
    }

    #[test]
    fn pointer_only_stall_requires_activity_and_cannot_loop_over_a_static_menu() {
        let mut mode = DesktopMode::default();
        mode.arm(100);
        assert!(!mode.stalled(2_099, || Some(0)));
        assert!(!mode.stalled(2_100, || None));
        assert!(!mode.stalled(3_000, || Some(2_500)));
        assert!(mode.stalled(3_100, || Some(50)));
        mode.arm(3_200);
        assert!(!mode.stalled(6_000, || Some(0)));
        mode.arm(18_000);
        assert!(!mode.stalled(18_100, || Some(0)));
        assert!(mode.stalled(20_000, || Some(0)));
    }
}
