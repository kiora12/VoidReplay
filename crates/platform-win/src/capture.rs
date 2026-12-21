// Module: void-platform-win::capture
// Purpose: Shared worker-thread sink, CaptureMsg enum, and thread launchers for video and audio capture pipelines.
// Key items: CaptureMsg, WorkerSink, spawn_video, spawn_audio.
// Notes: Uses bounded crossbeam channels and an AtomicBool stop flag so capture threads exit promptly and report errors without panicking.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crossbeam_channel::Sender;
use void_core::{Budget, CaptureEvent, Packet, Settings, Source, Track};

use crate::{audio, video};

/// Join the Windows multimedia scheduler only for the lifetime of a
/// dedicated capture worker. MMCSS may be disabled on this computer.
#[cfg(windows)]
struct MediaTask(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl MediaTask {
    fn register(name: windows::core::PCWSTR) -> Option<Self> {
        use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let mut index = 0;
        // SAFETY: Both callers pass static, terminated task names. The index
        // is a writable local and zero requests a new multimedia task.
        unsafe { AvSetMmThreadCharacteristicsW(name, &raw mut index) }.ok().map(Self)
    }
}

#[cfg(windows)]
impl Drop for MediaTask {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::AvRevertMmThreadCharacteristics;
        // SAFETY: The guard is local to the registering thread. Its one
        // successful registration must be reverted exactly once on this thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// Query only the elapsed idle interval of this session. The last-input
/// timestamp wraps every 49.7 days, just like `GetTickCount`.
#[cfg(windows)]
#[must_use]
pub fn idle_ms() -> Option<u32> {
    use windows::Win32::{
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    };
    let mut info =
        LASTINPUTINFO { cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).ok()?, dwTime: 0 };
    // SAFETY: local buffer has the exact size requested by USER32.
    if !unsafe { GetLastInputInfo(&raw mut info) }.as_bool() {
        return None;
    }
    // SAFETY: no parameters. Ignore anomalous future input timestamps.
    let elapsed = unsafe { GetTickCount() }.wrapping_sub(info.dwTime);
    (elapsed <= u32::MAX / 2).then_some(elapsed)
}

#[cfg(not(windows))]
#[must_use]
pub const fn idle_ms() -> Option<u32> {
    None
}

#[derive(Debug)]
pub enum CaptureMsg {
    Packet(Packet),
    Track(Track),
    Event(CaptureEvent),
    End,
}

pub(crate) struct WorkerSink {
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    #[cfg_attr(not(windows), allow(dead_code))]
    standby: Arc<AtomicBool>,
    #[cfg_attr(not(windows), allow(dead_code))]
    budget: Budget,
}

impl WorkerSink {
    #[cfg(windows)]
    pub(crate) fn for_mic_test(tx: Sender<CaptureMsg>, stop: Arc<AtomicBool>) -> Self {
        Self { tx, stop, standby: Arc::default(), budget: Budget::default() }
    }

    #[cfg(all(windows, test))]
    pub(crate) fn for_test(tx: Sender<CaptureMsg>, stop: Arc<AtomicBool>) -> Self {
        Self { tx, stop, standby: Arc::default(), budget: Budget::default() }
    }

    #[cfg(windows)]
    pub(crate) fn in_standby(&self) -> bool {
        self.standby.load(Ordering::Acquire)
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn emit(&self, msg: CaptureMsg) {
        if self.tx.send_timeout(msg, Duration::from_millis(100)).is_err() {
            self.stop.store(true, Ordering::Release);
        }
    }

    pub(crate) fn emit_event(&self, event: CaptureEvent) {
        self.emit(CaptureMsg::Event(event));
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn emit_track(&self, track: Track) {
        self.emit(CaptureMsg::Track(track));
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn emit_packet(
        &self,
        track: void_core::TrackId,
        pts_us: i64,
        duration_us: i64,
        key: bool,
        bytes: &[u8],
    ) {
        if bytes.is_empty() || bytes.len() > 32 * 1024 * 1024 {
            return;
        }
        if let Some(data) = self.budget.allocate(bytes) {
            self.emit(CaptureMsg::Packet(Packet {
                track,
                pts_us,
                duration_us: duration_us.max(1),
                key,
                data,
            }));
        } else if !self.stop.swap(true, Ordering::AcqRel) {
            self.emit_event(CaptureEvent::Fatal(
                "Буфер переполнен. Сохранена доступная часть.".into(),
            ));
        }
    }
}

pub fn spawn_video(
    source: Source,
    settings: Settings,
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
) -> JoinHandle<()> {
    spawn_video_controlled(source, settings, tx, stop, budget, Arc::default())
}

pub fn spawn_video_controlled(
    source: Source,
    settings: Settings,
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
    standby: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let sink = WorkerSink { tx: tx.clone(), stop, budget, standby };
        #[cfg(windows)]
        let _task = MediaTask::register(windows::core::w!("Capture"));
        if let Err(err) = video::run_video(&sink, &source, &settings) {
            sink.emit_event(CaptureEvent::Fatal(err.to_string()));
        }
        let _ = tx.send(CaptureMsg::End);
    })
}

pub fn spawn_audio(
    source: Source,
    settings: Settings,
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
) -> JoinHandle<()> {
    spawn_audio_controlled(source, settings, tx, stop, budget, Arc::default())
}

pub fn spawn_audio_controlled(
    source: Source,
    settings: Settings,
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
    standby: Arc<AtomicBool>,
) -> JoinHandle<()> {
    spawn_audio_session(source, settings, tx, stop, budget, standby, Arc::default())
}

pub fn spawn_audio_session(
    source: Source,
    settings: Settings,
    tx: Sender<CaptureMsg>,
    stop: Arc<AtomicBool>,
    budget: Budget,
    standby: Arc<AtomicBool>,
    mic_muted: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let sink = WorkerSink { tx: tx.clone(), stop, budget, standby };
        #[cfg(windows)]
        let _task = MediaTask::register(windows::core::w!("Audio"));
        if let Err(err) = audio::run_audio(&sink, &source, &settings, &mic_muted)
            && !sink.is_stopped()
        {
            sink.emit_event(CaptureEvent::Fatal(err.to_string()));
        }
        let _ = tx.send(CaptureMsg::End);
    })
}
