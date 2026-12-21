//! Explicit three-second, memory-only check. The input is closed before
//! playback. All COM calls happen on one dedicated worker thread.
use super::{AudioSource, ComApartment, HOLDBACK, HZ_I64, Voice, clock_samples, enumerator};
use crate::{capture::WorkerSink, error::PlatformError};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use void_core::{
    Settings,
    microphone::{MicProcessing, MicTestStatus},
};
use windows::Win32::{
    Foundation::WAIT_FAILED,
    Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, IAudioClient,
        IAudioRenderClient, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole, eRender,
    },
    System::{Com::CLSCTX_ALL, Threading::WaitForSingleObject},
};

#[derive(Debug)]
pub struct MicCheck {
    id: String,
    filters: MicProcessing,
    stop: Arc<AtomicBool>,
    report: Arc<Mutex<MicTestStatus>>,
    task: Option<JoinHandle<()>>,
}

impl MicCheck {
    pub fn start(cfg: &Settings) -> Result<Self, PlatformError> {
        if !cfg.mic_enabled() {
            return Err(PlatformError::msg("Включите микрофон для проверки"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let report = Arc::new(Mutex::new(MicTestStatus::Listening { input: 0 }));
        let filters = cfg.mic_processing();
        let id = cfg.mic.clone();
        let cancel = Arc::clone(&stop);
        let state = Arc::clone(&report);
        let task = thread::Builder::new()
            .name("void-mic-check".into())
            .spawn(move || {
                let update = |s| {
                    if let Ok(mut view) = state.lock() {
                        *view = s;
                    }
                };
                if let Err(e) = preview(&id, filters, &cancel, &update) {
                    update(MicTestStatus::Failed(e.to_string()));
                }
            })
            .map_err(|e| PlatformError::msg(e.to_string()))?;
        Ok(Self { id: cfg.mic.clone(), filters, stop, report, task: Some(task) })
    }

    #[must_use]
    pub fn matches(&self, cfg: &Settings) -> bool {
        !self.stop.load(Ordering::Acquire)
            && cfg.mic_enabled()
            && self.id == cfg.mic
            && self.filters == cfg.mic_processing()
    }

    /// Ask the worker to stop without joining a device activation on the UI thread.
    #[must_use]
    pub fn cancel(&self) -> bool {
        self.stop.store(true, Ordering::Release);
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }

    #[must_use]
    pub fn status(&self) -> MicTestStatus {
        self.report
            .lock()
            .map_or_else(|_| MicTestStatus::Failed("Проверка прервана".into()), |s| s.clone())
    }
}

impl Drop for MicCheck {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
fn percent(x: f32) -> i32 {
    (100. * x.clamp(0., 1.)).round() as i32
}

fn preview(
    id: &str,
    filters: MicProcessing,
    cancel: &Arc<AtomicBool>,
    update: &impl Fn(MicTestStatus),
) -> Result<(), PlatformError> {
    let _com = ComApartment::init()?;
    let (tx, rx) = crossbeam_channel::bounded(8);
    let sink = WorkerSink::for_mic_test(tx, Arc::clone(cancel));
    let mut mic = AudioSource::init(&sink, 1, 0, id, 100)?;
    mic.voice = Voice::new(filters);
    if sink.is_stopped() {
        return Ok(());
    }
    mic.start()?;
    let mut cursor = clock_samples();
    let end = cursor.saturating_add(3 * HZ_I64);
    let mut next = cursor;
    let mut pcm = Vec::<[i16; 2]>::with_capacity(3 * 48_000);
    let mut peak = 0.0_f32;
    let mut raw_peak = 0.0_f32;
    let deadline = Instant::now() + Duration::from_secs(5);
    while cursor < end {
        if Instant::now() >= deadline {
            return Err(PlatformError::msg("Тайм-аут проверки микрофона"));
        }
        if sink.is_stopped() {
            return Ok(());
        }
        // SAFETY: this live event belongs to the microphone on this worker.
        if unsafe { WaitForSingleObject(mic.ready.0, 15) } == WAIT_FAILED {
            return Err(PlatformError::msg("Сбой ожидания микрофона"));
        }
        mic.drain(&sink)?;
        while rx.try_recv().is_ok() {}
        let now = clock_samples();
        let until = now.saturating_sub(HOLDBACK).min(end);
        if now >= next {
            let level = std::mem::take(&mut mic.peak);
            raw_peak = raw_peak.max(level);
            update(MicTestStatus::Listening { input: percent(level) });
            next = now.saturating_add(HZ_I64 / 10);
        }
        while cursor < until {
            let frame = mic.window.get(cursor);
            peak = peak.max(frame[0].abs()).max(frame[1].abs());
            #[allow(clippy::cast_possible_truncation)]
            pcm.push(frame.map(|x| (x.clamp(-1., 1.) * 32767.).round() as i16));
            cursor += 1;
        }
    }
    let input = percent(raw_peak.max(mic.peak));
    let output = percent(peak);
    drop(mic);
    if !sink.is_stopped() && peak > 0.000_1 {
        update(MicTestStatus::Playback { input, output });
        play(&pcm, cancel)?;
    }
    update(MicTestStatus::Done { input, output });
    Ok(())
}

fn play(pcm: &[[i16; 2]], cancel: &AtomicBool) -> Result<(), PlatformError> {
    let output_error = |err: windows::core::Error| PlatformError::Win32 {
        action: "Прослушивание микрофона",
        detail: err.to_string(),
    };
    let devices = enumerator()?;
    // SAFETY: the preview worker holds a COM apartment throughout playback.
    let device =
        unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(output_error)?;
    // SAFETY: asks the selected default playback endpoint for an audio client.
    let client: IAudioClient =
        unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(output_error)?;
    let fmt = WAVEFORMATEX {
        wFormatTag: u16::try_from(WAVE_FORMAT_PCM).unwrap_or(1),
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 192_000,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: PCM16 stereo format on the stack, shared output with automatic resampling.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            400_000,
            0,
            &raw const fmt,
            None,
        )
    }
    .map_err(output_error)?;
    // SAFETY: client initialization succeeded and owns the output buffer.
    let capacity = unsafe { client.GetBufferSize() }.map_err(output_error)?;
    // SAFETY: request the render service on this initialized playback client.
    let render: IAudioRenderClient = unsafe { client.GetService() }.map_err(output_error)?;
    let mut rest = pcm;
    let mut started = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cancel.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            return Err(PlatformError::msg("Устройство вывода не отвечает"));
        }
        // SAFETY: padding is queried on the worker owning the initialized client.
        let queued = unsafe { client.GetCurrentPadding() }.map_err(output_error)?;
        if rest.is_empty() && queued == 0 {
            break;
        }
        let n =
            usize::try_from(capacity.saturating_sub(queued)).unwrap_or_default().min(rest.len());
        if n == 0 {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let count = u32::try_from(n).map_err(|_| PlatformError::msg("Ошибка буфера вывода"))?;
        let (part, remaining) = rest.split_at(n);
        // SAFETY: count never exceeds the free portion of the shared output buffer.
        let dst = unsafe { render.GetBuffer(count) }.map_err(output_error)?;
        if dst.is_null() {
            return Err(PlatformError::msg("Нет буфера вывода"));
        }
        // SAFETY: part contains exactly count frames of interleaved two-channel PCM16
        // and does not overlap the output buffer with the same four-byte frame stride.
        unsafe {
            std::ptr::copy_nonoverlapping(part.as_ptr().cast::<u8>(), dst, size_of_val(part));
        }
        // SAFETY: release exactly the number of frames just acquired and initialized.
        unsafe { render.ReleaseBuffer(count, 0) }.map_err(output_error)?;
        rest = remaining;
        if !started {
            // SAFETY: the first block is queued on a not-yet-started client.
            unsafe { client.Start() }.map_err(output_error)?;
            started = true;
        }
    }
    if started {
        // SAFETY: worker released all acquired render buffers and owns the started stream.
        unsafe { client.Stop() }.map_err(output_error)?;
    }
    Ok(())
}
