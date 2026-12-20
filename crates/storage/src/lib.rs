// Module: void-storage
// Purpose: Disk export jobs for instant clips and continuous recordings, atomic temp-file publish with JSON sidecars, ffprobe validation, remux/trim/recovery, gallery scan, and preview frame decoding.
// Key items: WriteCommand, Results, Job, tmp, metadata, remux, gallery, extract_preview_frame.
// Notes: Writes *.partial.mp4 first, verifies streams/duration via ffprobe in a child process with timeout, atomically renames without overwriting, and never uses unsafe code.

pub mod error;
pub mod process;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use chrono::{DateTime, Local};
use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};
use void_core::{ClipInfo, Packet, Track, US, mp4::readable_prefix};
use void_media::MuxWriter;
use void_platform_win::{free_space, move_file_no_replace};

pub use error::StorageError;
use process::run_command;

static SEQ: AtomicUsize = AtomicUsize::new(0);
static VERIFY: Mutex<()> = Mutex::new(());

#[derive(Debug)]
pub enum WriteCommand {
    Data(Packet, i64),
    Mark(i64),
    Finish,
}

pub type Results = Sender<Result<String, StorageError>>;

#[derive(Debug, Clone)]
pub struct Job {
    pub dir: PathBuf,
    pub game: String,
    pub fps: i32,
    pub tracks: Vec<Track>,
}

impl Job {
    fn start(&self, tag: &str) -> Result<(MuxWriter, PathBuf), StorageError> {
        let path = tmp(&self.dir, tag)?;
        let writer = MuxWriter::new(&path, &self.tracks, self.fps, false)?;
        Ok((writer, path))
    }

    pub fn clip(
        &self,
        packets: Vec<Packet>,
        start_us: i64,
        marks: &[i64],
    ) -> Result<String, StorageError> {
        let expected: u64 =
            packets.iter().map(|p| u64::try_from(p.data.bytes.len()).unwrap_or(0)).sum();
        if let Some(free) = free_space(&self.dir)
            && free <= expected.saturating_add(2_000_000)
        {
            return Err(StorageError::msg("Недостаточно места в папке записей"));
        }
        if !packets.iter().any(Packet::is_idr) {
            return Err(StorageError::msg("Нет доступного ключевого кадра"));
        }
        let (mut writer, path) = self.start("Clip")?;
        for packet in packets {
            writer.write_packet(&packet, packet.pts_us.saturating_sub(start_us))?;
        }
        writer.close()?;
        publish(&path, marks, &self.game, Some(self.tracks.len()))
    }

    pub fn record(&self, rx: &Receiver<WriteCommand>) -> Result<String, StorageError> {
        const HEADROOM: u64 = 64 * 1024 * 1024;
        if free_space(&self.dir).is_some_and(|bytes| bytes <= HEADROOM) {
            return Err(StorageError::msg("Недостаточно места для начала записи"));
        }
        let (mut writer, path) = self.start("Session")?;
        let mut marks = Vec::new();
        let mut finished = false;
        for msg in rx {
            match msg {
                WriteCommand::Data(packet, rel_us) => {
                    if packet.is_idr()
                        && rel_us > 0
                        && free_space(&self.dir).is_some_and(|bytes| bytes < HEADROOM)
                    {
                        writer.close()?;
                        let ok = publish(&path, &marks, &self.game, Some(self.tracks.len()))?;
                        return Ok(format!("Мало места · {ok}"));
                    }
                    writer.write_packet(&packet, rel_us)?;
                }
                WriteCommand::Mark(rel_us) => marks.push(rel_us),
                WriteCommand::Finish => {
                    finished = true;
                    break;
                }
            }
        }
        writer.close()?;
        if !finished {
            return Err(StorageError::msg(
                "Очередь записи переполнена. Частичный файл оставлен для восстановления",
            ));
        }
        publish(&path, &marks, &self.game, Some(self.tracks.len()))
    }
}

pub fn tmp(dir: &Path, tag: &str) -> Result<PathBuf, StorageError> {
    fs::create_dir_all(dir)?;
    let name = format!(
        "VOID_{}_{}_{:03}.partial.mp4",
        Local::now().format("%Y-%m-%d_%H-%M-%S-%3f"),
        tag,
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(name);
    fs::File::create_new(&path)
        .map_err(|e| StorageError::msg(format!("Не удалось создать временный файл: {e}")))?;
    Ok(path)
}

fn tool(name: &str) -> Result<Command, StorageError> {
    let local = std::env::current_exe()?.with_file_name(format!("{name}.exe"));
    let bin = if local.is_file() {
        local
    } else {
        let dir = std::env::var_os("FFMPEG_DIR").ok_or_else(|| {
            StorageError::msg("Положите ffmpeg.exe и ffprobe.exe рядом с VoidReplay.exe")
        })?;
        PathBuf::from(dir).join("bin").join(format!("{name}.exe"))
    };
    if !bin.is_file() {
        return Err(StorageError::msg(format!("Нет файла {}", bin.display())));
    }
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    Ok(cmd)
}

fn check(path: &Path, streams: Option<usize>) -> Result<f64, StorageError> {
    let _guard = VERIFY.lock().unwrap_or_else(PoisonError::into_inner);
    let data = run_command(
        tool("ffprobe")?
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:stream=codec_type",
                "-of",
                "json",
            ])
            .arg(path),
        Duration::from_secs(10),
    )?;
    let info: Value = serde_json::from_slice(&data)?;
    let len = info
        .get("format")
        .and_then(|v| v.get("duration"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .parse::<f64>()?;
    let list = info
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| StorageError::msg("Нет потоков"))?;
    let has_video =
        list.iter().any(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"));
    if !(len > 0.0 && len.is_finite() && has_video) {
        return Err(StorageError::msg("Видеопоток пуст"));
    }
    if let Some(expected_count) = streams {
        let audio_count = list
            .iter()
            .filter(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"))
            .count();
        if audio_count + 1 != expected_count {
            return Err(StorageError::msg("Не все аудиодорожки сохранились"));
        }
    }
    for start in [0.0, (len - 1.0).max(0.0)] {
        run_command(
            tool("ffmpeg")?
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-xerror",
                    "-threads",
                    "2",
                    "-ss",
                    &format!("{start:.6}"),
                    "-i",
                ])
                .arg(path)
                .args([
                    "-t",
                    "1",
                    "-map",
                    "0:v:0",
                    "-map",
                    "0:a?",
                    "-fps_mode",
                    "passthrough",
                    "-enc_time_base:v",
                    "demux",
                    "-f",
                    "null",
                    "-",
                ]),
            Duration::from_secs(15),
        )?;
        if len <= 1.0 {
            break;
        }
    }
    Ok(len)
}

#[must_use]
pub fn metadata(path: &Path) -> Value {
    let json_path = path.with_extension("json");
    if fs::metadata(&json_path).is_ok_and(|m| m.len() < 2_000_000) {
        fs::read(json_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

fn publish(
    partial_path: &Path,
    marks: &[i64],
    game: &str,
    streams: Option<usize>,
) -> Result<String, StorageError> {
    let len = check(partial_path, streams)?;
    let partial_name = partial_path
        .file_name()
        .ok_or_else(|| StorageError::msg("Некорректный путь к файлу"))?
        .to_string_lossy()
        .replace(".partial.mp4", ".mp4");
    let final_path = partial_path.with_file_name(&partial_name);
    move_file_no_replace(partial_path, &final_path)
        .map_err(|_| StorageError::msg("Не удалось переименовать файл. Исходник сохранён"))?;

    #[allow(clippy::cast_precision_loss)]
    let us_f64 = US as f64;
    let mark_secs: Vec<f64> = marks
        .iter()
        .map(|&t| {
            #[allow(clippy::cast_precision_loss)]
            let secs = t as f64 / us_f64;
            secs.clamp(0.0, (len - 0.001).max(0.0))
        })
        .collect();
    let meta = json!({
        "name": partial_name,
        "duration": len,
        "marks": mark_secs,
        "game": game,
        "date": Local::now().to_rfc3339()
    });
    let temp_json = final_path.with_extension("json.tmp");
    let final_json = final_path.with_extension("json");
    let sidecar_res = write_sidecar(&temp_json, &final_json, &meta);
    if sidecar_res.is_err() {
        let _ = fs::remove_file(&temp_json);
    }
    Ok(format!(
        "{} · {:.1} с",
        if sidecar_res.is_ok() {
            "Видео сохранено"
        } else {
            "Видео сохранено без меток"
        },
        len
    ))
}

fn write_sidecar(temp_json: &Path, final_json: &Path, meta: &Value) -> Result<(), StorageError> {
    let mut file = fs::File::create_new(temp_json)?;
    file.write_all(&serde_json::to_vec_pretty(meta)?)?;
    file.sync_all()?;
    drop(file);
    move_file_no_replace(temp_json, final_json)?;
    Ok(())
}

pub fn remux(src: &Path, trim: Option<(f64, f64)>) -> Result<String, StorageError> {
    let meta = metadata(src);
    let parent = src.parent().ok_or_else(|| StorageError::msg("Нет каталога"))?;
    let dst = tmp(parent, if trim.is_some() { "Copy" } else { "Recovered" })?;
    let mut cmd = tool("ffmpeg")?;
    cmd.args(["-nostdin", "-v", "error", "-y"]);
    let mut offset = 0.0_f64;
    if let Some((start_s, end_s)) = trim {
        if !(start_s.is_finite() && end_s.is_finite() && start_s >= 0.0 && end_s > start_s) {
            return Err(StorageError::msg("Неверный интервал"));
        }
        let probe_bytes = run_command(
            tool("ffprobe")?
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-read_intervals",
                    &format!("{start_s:.6}%+#1"),
                    "-show_entries",
                    "packet=pts_time,flags",
                    "-of",
                    "json",
                ])
                .arg(src),
            Duration::from_secs(10),
        )?;
        let key: Value = serde_json::from_slice(&probe_bytes)?;
        offset = key
            .get("packets")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|p| p.get("pts_time"))
            .and_then(Value::as_str)
            .unwrap_or("0")
            .parse::<f64>()?
            .max(0.0);
        cmd.args(["-ss", &format!("{offset:.6}"), "-i"])
            .arg(src)
            .args(["-t", &format!("{:.6}", end_s - offset)]);
    } else {
        let mut reader = fs::File::open(src)?;
        let file_len = reader.metadata()?.len();
        if let Some(end) = readable_prefix(&mut reader, file_len)? {
            cmd.arg("-i").arg(format!("subfile,,start,0,end,{end},,:{}", src.display()));
        } else {
            cmd.arg("-i").arg(src);
        }
    }
    run_command(
        cmd.args(["-map", "0:v:0", "-map", "0:a?", "-c", "copy", "-movflags", "+faststart"])
            .arg(&dst),
        Duration::from_secs(600),
    )?;
    #[allow(clippy::cast_precision_loss)]
    let us_f64 = US as f64;
    let marks: Vec<i64> = meta
        .get("marks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .filter(|&t| t >= offset && trim.is_none_or(|(_, end_s)| t < end_s))
        .map(|t| {
            #[allow(clippy::cast_possible_truncation)]
            let micros = ((t - offset) * us_f64).round() as i64;
            micros
        })
        .collect();
    let game = meta.get("game").and_then(Value::as_str).unwrap_or("VOID");
    publish(&dst, &marks, game, None)
}

pub fn extract_preview_frame(
    path: &Path,
    at_secs: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, StorageError> {
    if !at_secs.is_finite() || at_secs < 0.0 || width == 0 || height == 0 {
        return Err(StorageError::msg("Некорректные параметры предпросмотра"));
    }
    let filter = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:black"
    );
    let rgba = run_command(
        tool("ffmpeg")?
            .args(["-nostdin", "-v", "error", "-ss", &format!("{at_secs:.3}"), "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                &filter,
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ]),
        Duration::from_secs(10),
    )?;
    let expected = usize::try_from(width)
        .unwrap_or(0)
        .saturating_mul(usize::try_from(height).unwrap_or(0))
        .saturating_mul(4);
    if rgba.len() != expected {
        return Err(StorageError::msg("Не удалось получить кадр предпросмотра"));
    }
    Ok(rgba)
}

#[must_use]
pub fn gallery(dir: &Path) -> (Vec<ClipInfo>, Vec<PathBuf>) {
    let mut paths = Vec::new();
    let mut partials = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let lossy = name.to_string_lossy();
            if !lossy.starts_with("VOID_")
                || !lossy.ends_with(".mp4")
                || !entry.file_type().is_ok_and(|ft| ft.is_file())
            {
                continue;
            }
            if lossy.ends_with(".partial.mp4") {
                partials.push(entry.path());
            } else {
                paths.push(entry.path());
            }
        }
    }
    paths.sort_unstable_by(|a, b| b.cmp(a));
    let clips = paths
        .into_iter()
        .filter_map(|path| {
            let file_name = path.file_name()?.to_string_lossy().into_owned();
            let id = file_name.trim_end_matches(".mp4").to_owned();
            let meta = metadata(&path);
            let file_meta = path.metadata().ok();
            let date = file_meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .map(|v| DateTime::<Local>::from(v).to_rfc3339())
                .unwrap_or_default();
            let size = file_meta.map_or(0, |m| m.len());
            let game = meta.get("game").and_then(Value::as_str).unwrap_or("VOID").to_owned();
            let duration = meta.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            let marks = meta
                .get("marks")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            Some(ClipInfo { id, name: file_name, game, duration, date, size, marks, path })
        })
        .collect();
    (clips, partials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_empty_recording() {
        assert!(check(Path::new("missing-test-nofile.mp4"), Some(2)).is_err());
    }

    #[test]
    #[ignore = "requires an H264/AAC fixture in VOID_TEST_MEDIA"]
    fn copy_recover_collisions() -> Result<(), StorageError> {
        let src = PathBuf::from(
            std::env::var("VOID_TEST_MEDIA")
                .map_err(|_| StorageError::msg("VOID_TEST_MEDIA not set"))?,
        );
        let dir = src.parent().unwrap().join(format!("checks-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let stem = dir.join("VOID_Original.mp4");
        fs::copy(&src, &stem)?;
        fs::write(stem.with_extension("json"), br#"{"marks":[0.05,2.4,6.7]}"#)?;
        let original = fs::read(&stem)?;
        remux(&stem, Some((1.45, 3.8)))?;
        let copy = gallery(&dir).0.into_iter().map(|c| c.path).find(|f| *f != stem).unwrap();
        let length = check(&copy, Some(3))?;
        assert!((2.3..=3.9).contains(&length));
        assert_eq!(metadata(&copy)["marks"].as_array().unwrap().len(), 1);
        assert_eq!(original, fs::read(&stem)?);
        let partial = dir.join("VOID_Original.partial.mp4");
        fs::copy(&copy, &partial)?;
        assert!(publish(&partial, &[], "test", Some(3)).is_err());
        assert_eq!(original, fs::read(&stem)?);
        let damaged = dir.join("VOID_Damaged.partial.mp4");
        run_command(
            tool("ffmpeg")?
                .arg("-i")
                .arg(&stem)
                .args(["-map", "0", "-c", "copy", "-movflags", "frag_keyframe+empty_moov"])
                .arg(&damaged),
            Duration::from_secs(30),
        )?;
        let n = fs::metadata(&damaged)?.len();
        fs::OpenOptions::new().write(true).open(&damaged)?.set_len(n - n / 5)?;
        remux(&damaged, None)?;
        assert_eq!(fs::metadata(&damaged)?.len(), n - n / 5);
        assert_eq!(gallery(&dir).0.len(), 3);
        Ok(())
    }
}
