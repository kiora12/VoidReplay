//! Windows' reverse frame step can subtract a nominal duration even on VFR.
//! Read a small packet window only after a step. Keep the PTS (presentation,
//! not decode order) on the player worker and seek to adjacent samples.
use super::{Cmd, Duration, Player};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use void_storage::{INPUT_FORMATS, process::run_command, tool};

#[derive(Default)]
pub(super) struct Timeline {
    path: PathBuf,
    window: Window,
    cursor: Option<f64>,
}

#[derive(Default)]
struct Window {
    times: Vec<f64>,
    origin: f64,
    eof: bool,
    at_start: bool,
}

const LIMIT: usize = 2048;

impl Window {
    fn read(path: &Path, seek: Option<f64>) -> Result<Self> {
        let start = seek.map(|t| format!("{t:.6}")).unwrap_or_default();
        let data = run_command(
            tool("ffprobe")?
                .args([
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file",
                    "-format_whitelist",
                    INPUT_FORMATS,
                    "-select_streams",
                    "v:0",
                    "-read_intervals",
                    &format!("{start}%+#{LIMIT}"),
                    "-show_entries",
                    "packet=pts_time:format=start_time",
                    "-of",
                    "json",
                ])
                .arg(path),
            Duration::from_secs(3),
        )?;
        let info: serde_json::Value = serde_json::from_slice(&data)?;
        let seconds =
            |v: &serde_json::Value| v.as_str()?.parse::<f64>().ok().filter(|n| n.is_finite());
        let origin = info.pointer("/format/start_time").and_then(seconds).unwrap_or_default();
        let packets =
            info.get("packets").and_then(serde_json::Value::as_array).context("Нет видеокадров")?;
        let mut times: Vec<_> = packets
            .iter()
            .filter_map(|p| p.get("pts_time").and_then(seconds))
            .map(|t| t - origin)
            .filter(|t| *t >= -0.000_001)
            .map(|t| t.max(0.))
            .collect();
        times.sort_unstable_by(f64::total_cmp);
        times.dedup();
        ensure!(!times.is_empty(), "В файле нет временных меток кадров");
        Ok(Self { times, origin, eof: packets.len() < LIMIT, at_start: seek.is_none() })
    }

    fn target(&self, position: f64, delta: i32) -> Option<f64> {
        let first = *self.times.first()?;
        let last = *self.times.last()?;
        // ffprobe rounds to microseconds. The playback clock uses 100 ns units.
        let now = position + 0.000_001;
        if now < first && !self.at_start || now >= last && !self.eof {
            return None;
        }
        let current = self.times.partition_point(|&t| t <= now).saturating_sub(1);
        let target = i64::try_from(current).ok()?.checked_add(i64::from(delta))?;
        if target < 0 {
            return self.at_start.then_some(first);
        }
        let idx = usize::try_from(target).ok()?;
        // At the right boundary of a decode-order packet batch, some B frames
        // may still be missing. Recenter before a jump into this tail.
        if !self.eof && idx.saturating_add(32) >= self.times.len() {
            return None;
        }
        self.times.get(idx).copied().or_else(|| self.eof.then_some(last))
    }
}

impl Timeline {
    fn resolve(&mut self, pos: f64, delta: i32) -> Result<f64> {
        if self.window.times.is_empty() {
            self.window = Window::read(&self.path, None)?;
        }
        if let Some(t) = self.window.target(pos, delta) {
            return Ok(t);
        }
        // Read from a previous keyframe, including enough predecessors for a burst.
        let begin = (pos > 3.).then_some(pos - 3. + self.window.origin);
        self.window = Window::read(&self.path, begin)?;
        self.window.target(pos, delta).context("Не удалось определить соседний кадр")
    }

    pub(super) fn apply(&mut self, player: Option<&mut Player>, cmd: &Cmd) -> Result<()> {
        match cmd {
            Cmd::Open { path, .. } => *self = Self { path: path.clone(), ..Self::default() },
            Cmd::Close => *self = Self::default(),
            Cmd::Pause(false) | Cmd::Seek(_) => self.cursor = None,
            Cmd::Step(delta) if *delta != 0 => {
                let p = player.context("Дождитесь открытия видео")?;
                let state = p.state()?;
                ensure!(state.paused && state.duration > 0., "Поставьте видео на паузу");
                let pos = self.cursor.unwrap_or(state.position);
                let next = self.resolve(pos, *delta)?;
                // Round a microsecond-precision PTS up, never into its predecessor.
                p.seek(next + 0.000_001)?;
                self.cursor = Some(next);
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vfr_times_clip_at_edges_and_recentre_incomplete_windows() {
        let mut w = Window {
            times: vec![0., 0.016_667, 0.050, 0.066_667],
            origin: 0.,
            at_start: true,
            eof: true,
        };
        assert_eq!(w.target(0.016_666_6, 1), Some(0.050));
        assert_eq!(w.target(0.050, -1), Some(0.016_667));
        assert_eq!(w.target(0.061, -2), Some(0.));
        assert_eq!(w.target(0., -1), Some(0.));
        assert_eq!(w.target(1., 1), Some(0.066_667));
        w.at_start = false;
        w.eof = false;
        assert_eq!(w.target(0., -1), None);
        assert_eq!(w.target(1., 1), None);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires VOID_STEP_MEDIA VFR pattern, D3D11 and FFmpeg"]
    fn frame_step_test() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("VOID_STEP_MEDIA").context("VOID_STEP_MEDIA")?);
        let mut p = Player::open(&path, 0.)?;
        p.mute(true)?;
        let mut t = Timeline::default();
        t.apply(None, &Cmd::Open { path, at_secs: 0. })?;
        let read = |p: &mut Player| -> Result<_> {
            let at = std::time::Instant::now();
            let mut last = None;
            loop {
                if let Some(f) = p.poll(Duration::from_millis(15))? {
                    last = Some(f.bgra);
                }
                if last.is_some() && at.elapsed() > Duration::from_millis(300) {
                    break;
                }
                ensure!(at.elapsed() < Duration::from_secs(6), "Missing video frame");
            }
            last.context("No image")
        };
        read(&mut p)?;
        p.pause(true)?;
        p.seek(1.)?;
        let start = read(&mut p)?;
        let mut frames = Vec::new();
        for (dir, want) in [(1, 1.016_667), (1, 1.050), (-1, 1.016_667), (-1, 1.)] {
            t.apply(Some(&mut p), &Cmd::Step(dir))?;
            frames.push(read(&mut p)?);
            let s = p.state()?;
            eprintln!("frame {want:.6} position {:.7}", s.position);
            assert!(s.paused && (s.position - want).abs() < 0.000_01);
        }
        let [first, second, back, home] = frames.as_slice() else {
            anyhow::bail!("4 frames expected")
        };
        assert!(
            start != *first && first != second && first == back && start == *home,
            "unexpected frame order"
        );
        Ok(())
    }
}
