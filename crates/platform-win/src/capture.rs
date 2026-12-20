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
    budget: Budget,
}

impl WorkerSink {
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
    thread::spawn(move || {
        let sink = WorkerSink { tx: tx.clone(), stop, budget };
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
    thread::spawn(move || {
        let sink = WorkerSink { tx: tx.clone(), stop, budget };
        if let Err(err) = audio::run_audio(&sink, &source, &settings)
            && !sink.is_stopped()
        {
            sink.emit_event(CaptureEvent::Fatal(err.to_string()));
        }
        let _ = tx.send(CaptureMsg::End);
    })
}
