//! An explicit request for one open clip. Never scan or decode the library.
//! Bound the number of packets, subprocess time, queued jobs and replies.
mod images;
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use eframe::egui;
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use void_core::TrackId;
use void_storage::{INPUT_FORMATS, process::run_cancellable, tool};
use void_ui::{ClipCheck, ClipReport, ImageCheck, Playback};

const LIMIT: usize = 32_000;

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Stream>,
    packets: Vec<Packet>,
    #[serde(default)]
    format: Format,
}

#[derive(Deserialize, Default)]
struct Format {
    start_time: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    index: u32,
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    tags: Option<Tags>,
    disposition: Option<Disposition>,
}
#[derive(Deserialize)]
struct Disposition {
    attached_pic: Option<u8>,
}

#[derive(Deserialize)]
struct Tags {
    handler_name: Option<String>,
}

#[derive(Deserialize)]
struct Packet {
    stream_index: u32,
    pts_time: Option<String>,
}

fn timestamp(raw: Option<&str>) -> Option<f64> {
    raw?.parse::<f64>().ok().filter(|t| t.is_finite())
}

fn summarize(input: Probe) -> Result<ClipReport> {
    let video = input
        .streams
        .iter()
        .find(|s| {
            s.codec_type.as_deref() == Some("video")
                && s.disposition.as_ref().and_then(|d| d.attached_pic) != Some(1)
        })
        .context("Нет видеодорожки")?;
    let mut roles = [None; 4];
    let mut audio_tracks = 0_u32;
    for stream in input.streams.iter().filter(|s| s.codec_type.as_deref() == Some("audio")) {
        if let Ok(i) = usize::try_from(audio_tracks)
            && let Some(slot) = roles.get_mut(i)
            && let Some(handler) = stream.tags.as_ref().and_then(|t| t.handler_name.as_deref())
        {
            *slot =
                TrackId::ALL.into_iter().find(|id| id.is_audio() && id.handler_name() == handler);
        }
        audio_tracks = audio_tracks.saturating_add(1);
    }
    let partial = input.packets.len() >= LIMIT;
    let mut times: Vec<_> = input
        .packets
        .into_iter()
        .filter(|p| p.stream_index == video.index)
        .filter_map(|p| timestamp(p.pts_time.as_deref()))
        .collect();
    times.sort_unstable_by(f64::total_cmp);
    // The packet limit may cut a group of pictures in decode order.
    if partial && times.len() > 33 {
        times.truncate(times.len() - 32);
    }
    let &[first, .., last] = times.as_slice() else {
        anyhow::bail!("Для проверки нужны метки времени хотя бы двух видеокадров");
    };
    let origin = timestamp(input.format.start_time.as_deref()).unwrap_or(first);
    let span = last - first;
    ensure!(
        span > 0. && (span * 1000.).is_finite() && (first - origin).is_finite(),
        "Некорректная длительность видео"
    );
    let mut deltas = Vec::with_capacity(times.len() - 1);
    let mut gaps = 0;
    let mut longest = 0.;
    let mut at = 0.;
    for (&left, &right) in times.iter().zip(times.iter().skip(1)) {
        let gap = (right - left) * 1000.;
        if gap > 50.0005 {
            gaps += 1;
        }
        if gap > longest {
            longest = gap;
            at = (left - origin).max(0.);
        }
        deltas.push(gap);
    }
    let count = u32::try_from(deltas.len())?;
    let rank = (deltas.len() * 99).div_ceil(100) - 1;
    let (_, p99_ms, _) = deltas.select_nth_unstable_by(rank, f64::total_cmp);
    let fps = f64::from(count) / span;
    ensure!(fps.is_finite() && at.is_finite(), "Некорректные метки времени");
    Ok(ClipReport {
        size: [video.width.unwrap_or_default(), video.height.unwrap_or_default()],
        fps,
        span,
        partial,
        gaps,
        longest_ms: longest,
        longest_at: at,
        p99_ms: *p99_ms,
        audio_tracks,
        roles,
        images: ImageCheck::Unchecked,
    })
}

fn read(path: &Path, stop: &AtomicBool) -> Result<ClipReport> {
    let data = run_cancellable(
        tool("ffprobe")?
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                INPUT_FORMATS,
                "-read_intervals",
                &format!("%+#{LIMIT}"),
                "-show_entries",
                "packet=stream_index,pts_time:stream=index,codec_type,width,height:\
              stream_tags=handler_name:stream_disposition=attached_pic:format=start_time",
                "-of",
                "json=compact=1",
            ])
            .arg(path),
        Duration::from_secs(8),
        stop,
    )?;
    summarize(serde_json::from_slice(&data).context("Не удалось прочитать метки времени")?)
}

struct Request {
    path: PathBuf,
    ctx: egui::Context,
    target: egui::ViewportId,
    tx: Sender<ClipCheck>,
    stop: Arc<AtomicBool>,
    images: Option<(ClipReport, f64)>,
}

struct Pending {
    rx: Receiver<ClipCheck>,
    stop: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn worker() -> std::io::Result<Sender<Request>> {
    let (tx, rx) = bounded::<Request>(1);
    std::thread::Builder::new().name("void-clip-check".into()).spawn(move || {
        for job in rx {
            let result = if let Some((mut report, from)) = job.images {
                report.images = images::measure(&job.path, from, &job.stop)
                    .unwrap_or_else(|e| ImageCheck::Failed(e.to_string()));
                ClipCheck::Ready(report)
            } else {
                match read(&job.path, &job.stop) {
                    Ok(summary) => ClipCheck::Ready(summary),
                    Err(e) => ClipCheck::Failed(e.to_string()),
                }
            };
            if job.tx.try_send(result).is_ok() {
                job.ctx.request_repaint_of(job.target);
                job.ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        }
    })?;
    Ok(tx)
}

#[derive(Default)]
pub(super) struct Inspector {
    jobs: Option<Sender<Request>>,
    pending: Option<Pending>,
}

impl Inspector {
    pub(super) fn request(
        &mut self,
        ctx: &egui::Context,
        s: &mut Playback,
        overlay: bool,
        frames: bool,
    ) {
        if self.pending.is_some() {
            return;
        }
        let images = match (&s.check, frames) {
            (ClipCheck::Ready(report), true) => {
                Some((report.clone(), images::origin(s.position, s.duration)))
            }
            (ClipCheck::Ready(_), false) | (_, true) => return,
            (_, false) => None,
        };
        if self.jobs.is_none() {
            self.jobs = worker().ok();
        }
        let Some(jobs) = &self.jobs else {
            s.check = ClipCheck::Failed("Не удалось запустить проверку".into());
            return;
        };
        let (tx, rx) = bounded(1);
        let target = if overlay { super::super::overlay_id() } else { egui::ViewportId::ROOT };
        let stop = Arc::new(AtomicBool::new(false));
        let request = Request {
            path: s.path.clone(),
            ctx: ctx.clone(),
            target,
            tx,
            stop: Arc::clone(&stop),
            images,
        };
        if let Err(e) = jobs.try_send(request) {
            if e.is_disconnected() {
                self.jobs = None;
            }
            s.check = ClipCheck::Failed("Дождитесь предыдущей проверки и повторите попытку".into());
            return;
        }
        if let ClipCheck::Ready(info) = &mut s.check {
            info.images = ImageCheck::Running;
        } else {
            s.check = ClipCheck::Running;
        }
        self.pending = Some(Pending { rx, stop });
    }
    pub(super) fn poll(&mut self, s: &mut Playback) {
        let Some(pending) = &self.pending else {
            return;
        };
        s.check = match pending.rx.try_recv() {
            Ok(check) => check,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => ClipCheck::Failed("Проверка прервана".into()),
        };
        self.forget();
    }
    pub(super) fn forget(&mut self) {
        // Each open gets a unique receiver, even for the same file.
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_order_offset_and_tags_are_independent_of_audio_packet_order() -> Result<()> {
        let input: Probe = serde_json::from_value(serde_json::json!({
            "format":{"start_time":"-0.1"},
            "streams":[{"index":0,"codec_type":"video","disposition":{"attached_pic":1}},
              {"index":1,"codec_type":"audio","tags":{"handler_name":"Mix"}},
              {"index":2,"codec_type":"video","width":1920,"height":1080},
              {"index":3,"codec_type":"audio","tags":{"handler_name":"Mic"}},
              {"index":4,"codec_type":"audio","tags":{"handler_name":"unknown"}}],
            "packets":[{"stream_index":0,"pts_time":"3.0"},{"stream_index":2,"pts_time":"-0.1"},
              {"stream_index":2,"pts_time":"0.100"},{"stream_index":1,"pts_time":"1.6"},
              {"stream_index":2,"pts_time":"-0.050"},{"stream_index":2,"pts_time":"bad"},
              {"stream_index":2,"pts_time":"0.120"}]
        }))?;
        let report = summarize(input)?;
        assert_eq!(report.size, [1920, 1080]);
        assert_eq!(report.gaps, 1);
        assert!((report.longest_ms - 150.).abs() < 0.001);
        assert!((report.longest_at - 0.05).abs() < 0.001);
        assert!((report.fps - 3. / 0.22).abs() < 0.001);
        assert_eq!(report.roles, [Some(TrackId::Mix), Some(TrackId::Mic), None, None]);
        assert_eq!(report.audio_tracks, 3);
        Ok(())
    }

    #[test]
    fn rejects_duplicate_only_and_missing_pts() -> Result<()> {
        for t in ["0", "NaN", "inf"] {
            let input: Probe = serde_json::from_value(
                serde_json::json!({"streams":[{"index":0,"codec_type":"video"}],
                "packets":[{"stream_index":0,"pts_time":"0"},{"stream_index":0,"pts_time":t}]}),
            )?;
            assert!(summarize(input).is_err());
        }
        Ok(())
    }

    #[test]
    #[ignore = "local ffprobe and VOID_TEST_MEDIA"]
    fn read_real_clip_without_decoding_it() -> Result<()> {
        let file = PathBuf::from(std::env::var_os("VOID_TEST_MEDIA").context("VOID_TEST_MEDIA")?);
        let report = read(&file, &AtomicBool::new(false))?;
        eprintln!("clip inspection {report:?}");
        assert!((report.fps - 60.).abs() < 0.2);
        assert_eq!(report.size, [1920, 1080]);
        assert!(report.span > 1.);
        assert!(!report.partial);
        assert!(report.audio_tracks > 0);
        Ok(())
    }
}
