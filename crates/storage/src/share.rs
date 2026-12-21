//! Opt-in local MP4 copies with one audio track (or none), safe for sharing.
//! No calls to Discord, network access or automatic clipboard replacement.
use super::{
    CopyOutput, INPUT_FORMATS, Results, StorageError, check, check_clip_path, embed_verified,
    free_space, fs, move_file_no_replace, run_command, tmp, tool,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

static BUSY: AtomicBool = AtomicBool::new(false);
struct Reservation;
impl Drop for Reservation {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Share {
    pub start: f64,
    pub end: f64,
    pub limit_mb: u32,
    pub audio: Option<u32>,
}

impl Share {
    fn bitrate(self) -> Result<u32, StorageError> {
        if !self.start.is_finite()
            || !self.end.is_finite()
            || self.start < 0.
            || self.end <= self.start
            || !(1..=500).contains(&self.limit_mb)
        {
            return Err(StorageError::msg("Проверьте границы фрагмента и размер файла"));
        }
        // Decimal MB, including 12% safety margin for the container, metadata and encoder drift.
        let audio = if self.audio.is_some() { 128. } else { 0. };
        let rate = f64::from(self.limit_mb) * 7040. / (self.end - self.start) - audio;
        if rate < 180. {
            return Err(StorageError::msg("Укоротите фрагмент или увеличьте лимит размера"));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // Positive number clamped to at most 18 Mbit/s.
        Ok(rate.min(18_000.) as u32)
    }

    /// Reserve before starting the worker so repeated clicks cannot queue transcodes.
    pub fn spawn(self, root: PathBuf, path: PathBuf, tx: Results) -> Result<(), StorageError> {
        self.bitrate()?;
        check_clip_path(&root, &path)?;
        if BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            return Err(StorageError::msg("Дождитесь завершения экспорта для Discord"));
        }
        let guard = Reservation;
        std::thread::Builder::new().name("void-discord-copy".into()).spawn(move || {
            let _reservation = guard;
            let saved = self
                .save(&root, &path)
                .map(|_| "Копия для Discord сохранена рядом с оригиналом".to_string());
            let _ = tx.send(saved);
        })?;
        Ok(())
    }

    fn encode(self, src: &Path, dest: &Path, rate: u32) -> Result<(), StorageError> {
        let (width, height) = match rate {
            0..=999 => (640, 360),
            1000..=2899 => (960, 540),
            2900..=5999 => (1280, 720),
            _ => (1920, 1080),
        };
        let duration = self.end - self.start;
        let mut cmd = tool("ffmpeg")?;
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            INPUT_FORMATS,
            "-filter_threads",
            "1",
            "-threads",
            "2",
            "-ss",
            // A paused frame seek rounds a PTS upwards by one microsecond.
            // Include that sample at the beginning of a selected interval.
            &format!("{:.6}", (self.start - 0.000_002).max(0.)),
            "-i",
        ])
        .arg(src)
        .args([
            "-t",
            &format!("{duration:.6}"),
            "-map",
            "0:v:0",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-sn",
            "-dn",
        ]);
        if let Some(track) = self.audio {
            // A missing requested track is a failure, never an implicit switch to the mix.
            cmd.args([
                "-map",
                &format!("0:a:{track}"),
                "-c:a",
                "aac",
                "-ac",
                "2",
                "-ar",
                "48000",
                "-b:a",
                "128k",
            ]);
        } else {
            cmd.arg("-an");
        }
        let filter = format!(
            "scale=w='min(iw,{width})':h='min(ih,{height})':force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p"
        );
        let size = u64::from(self.limit_mb) * 1_000_000;
        let fps = if rate >= 4500 { "60" } else { "30" };
        let timeout = Duration::from_secs_f64(duration.mul_add(12., 60.).clamp(60., 1800.));
        run_command(
            cmd.args([
                "-vf",
                &filter,
                "-fpsmax:v",
                fps,
                "-c:v",
                "libopenh264",
                "-b:v",
                &format!("{rate}k"),
                "-threads:v",
                "2",
                "-movflags",
                "+faststart",
                "-fs",
                &size.to_string(),
            ])
            .arg(dest),
            timeout,
        )?;
        Ok(())
    }

    fn save(self, root: &Path, src: &Path) -> Result<PathBuf, StorageError> {
        let mut rate = self.bitrate()?;
        check_clip_path(root, src)?;
        let parent = src.parent().ok_or_else(|| StorageError::msg("Нет каталога"))?;
        let limit = u64::from(self.limit_mb) * 1_000_000;
        if free_space(parent).is_some_and(|bytes| bytes < limit + 2_000_000) {
            return Err(StorageError::msg("Недостаточно места для экспорта"));
        }
        let mut out = CopyOutput { path: tmp(parent, "Discord")?, pending: true };
        let stem = out
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(".partial"))
            .ok_or_else(|| StorageError::msg("Проверьте путь к клипу"))?;
        let name = format!("{stem}.mp4");
        let dest = parent.join(&name);
        for _ in 0..3 {
            self.encode(src, &out.path, rate)?;
            if fs::metadata(&out.path)?.len() + 4096 < limit {
                let seconds = check(&out.path, Some(usize::from(self.audio.is_some()) + 1))?;
                if (self.end - self.start - seconds).abs() > 0.25 {
                    return Err(StorageError::msg("Неполный фрагмент. Проверьте границы экспорта"));
                }
                let meta = serde_json::json!({"game":"Discord","date":chrono::Local::now().to_rfc3339(),"name":name,"marks":[],"duration":seconds});
                embed_verified(&out.path, &serde_json::to_vec(&meta)?)?;
                let file = fs::File::options().write(true).open(&out.path)?;
                if file.metadata()?.len() <= limit {
                    file.sync_all()?;
                    drop(file);
                    move_file_no_replace(&out.path, &dest)?;
                    out.pending = false;
                    return Ok(dest);
                }
            }
            rate = rate * 2 / 3;
            if rate < 150 {
                break;
            }
        }
        Err(StorageError::msg(
            "Не удалось уложиться в лимит. Укоротите фрагмент или увеличьте размер.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn size_budget_accounts_for_audio_and_rejects_bad_intervals() {
        let v = Share { start: 1., end: 31., limit_mb: 10, audio: None };
        let a = Share { audio: Some(0), ..v };
        assert_eq!(v.bitrate().unwrap_or_default() - a.bitrate().unwrap_or_default(), 128);
        for bad in [
            Share { limit_mb: 0, ..v },
            Share { limit_mb: 501, ..v },
            Share { end: 0., ..v },
            Share { start: f64::NAN, ..v },
            Share { end: 1e9, ..v },
        ] {
            assert!(bad.bitrate().is_err());
        }
    }

    #[test]
    #[ignore = "requires FFmpeg and VOID_STEP_MEDIA VFR pattern with 2 tracks"]
    fn export_one_track_or_muted() -> Result<(), StorageError> {
        let fixture = std::env::var_os("VOID_STEP_MEDIA")
            .ok_or_else(|| StorageError::msg("VOID_STEP_MEDIA"))?;
        let dir = std::env::temp_dir().join(format!(
            "void-share-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&dir)?;
        let source = dir.join("Тест с пробелами.mp4");
        fs::copy(fixture, &source)?;
        let input = fs::read(&source)?;
        let v = Share { start: 0.43, end: 5.63, limit_mb: 1, audio: Some(1) };
        for audio in [Some(1), None] {
            let out = Share { audio, ..v }.save(&dir, &source)?;
            assert!(fs::metadata(&out)?.len() <= 1_000_000);
            assert!((check(&out, Some(1 + usize::from(audio.is_some())))? - 5.2).abs() < 0.12);
            assert_ne!(out, source);
            fs::remove_file(out)?;
        }
        assert!(Share { audio: Some(99), ..v }.save(&dir, &source).is_err());
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        assert_eq!(fs::read(&source)?, input);
        fs::remove_file(&source)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
