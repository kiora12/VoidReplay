use crate::{Packet, Track, US, log};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Local};
use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};
use std::{
    ffi::{CString, c_char, c_void},
    fs,
    io::Read,
    os::windows::ffi::OsStrExt,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

type Output = *mut c_void;
unsafe extern "C" {
    fn vr_new(path: *const c_char, fps: i32, fragmented: i32) -> Output;
    fn vr_add(m: Output, i: i32, w: i32, h: i32, extra: *const u8, n: i32) -> i32;
    fn vr_header(m: Output) -> i32;
    fn vr_write(m: Output, i: i32, t: i64, d: i64, key: i32, bytes: *const u8, n: i32) -> i32;
    fn vr_close(m: Output) -> i32;
}
struct Writer(Output);
impl Writer {
    fn new(path: &Path, tracks: &[Track], fps: i32, fragmented: bool) -> Result<Self> {
        let name = CString::new(path.to_string_lossy().as_bytes())?;
        // SAFETY: strings and extradata are valid for each call and copied by libavformat.
        unsafe {
            let m = Self(vr_new(name.as_ptr(), fps, fragmented as i32));
            ensure!(
                !m.0.is_null(),
                "Не удалось открыть файл. Проверьте папку и место на диске"
            );
            for t in tracks {
                let size =
                    i32::try_from(t.extra.len()).context("Слишком большой заголовок дорожки")?;
                ensure!(
                    vr_add(m.0, t.i, t.w, t.h, t.extra.as_ptr(), size) >= 0,
                    "Ошибка настройки дорожки {}",
                    t.i
                );
            }
            ensure!(vr_header(m.0) >= 0, "Ошибка заголовка MP4");
            Ok(m)
        }
    }
    fn put(&mut self, p: &Packet, t: i64) -> Result<()> {
        let bytes = &p.data.bytes;
        let size = i32::try_from(bytes.len()).context("Пакет слишком велик для записи MP4")?;
        // SAFETY: Writer is thread local, owns the handle, and vr_write copies bytes synchronously.
        let e = unsafe { vr_write(self.0, p.i, t, p.d, p.key as i32, bytes.as_ptr(), size) };
        ensure!(e >= 0, "Ошибка записи {e} · дорожка {} · {t} мкс", p.i);
        Ok(())
    }
    fn close(mut self) -> Result<()> {
        let ptr = std::mem::replace(&mut self.0, std::ptr::null_mut());
        // SAFETY: handle was taken and will be destroyed exactly once.
        let r = unsafe { vr_close(ptr) };
        ensure!(r >= 0, "Не удалось завершить MP4 ({r})");
        Ok(())
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: unique non-null handle still owned by this Writer.
            unsafe {
                vr_close(self.0);
            }
        }
    }
}
static SEQ: AtomicUsize = AtomicUsize::new(0);
pub fn tmp(dir: &Path, tag: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let name = format!(
        "VOID_{}_{}_{:03}.partial.mp4",
        Local::now().format("%Y-%m-%d_%H-%M-%S-%3f"),
        tag,
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let p = dir.join(name);
    fs::File::create_new(&p).context("Не удалось создать временный файл")?;
    Ok(p)
}
fn tool(name: &str) -> Result<Command> {
    let bin = std::env::current_exe()?.with_file_name(format!("{name}.exe"));
    let bin = if bin.is_file() {
        bin
    } else {
        PathBuf::from(
            std::env::var_os("FFMPEG_DIR")
                .context("Положите ffmpeg.exe и ffprobe.exe рядом с VoidReplay.exe")?,
        )
        .join("bin")
        .join(format!("{name}.exe"))
    };
    ensure!(bin.is_file(), "Нет файла {}", bin.display());
    let mut cmd = Command::new(bin);
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}
fn run(cmd: &mut Command, timeout: u64) -> Result<Vec<u8>> {
    // ffprobe JSON can exceed the pipe capacity. Drain it from the start
    // while the caller remains available to enforce the process deadline.
    const LIMIT: u64 = 2 * 1024 * 1024;
    fn terminate(proc: &mut std::process::Child) {
        let _ = proc.kill();
        let _ = proc.wait();
    }
    let mut proc = cmd.stdout(Stdio::piped()).spawn()?;
    let t = Instant::now();
    let pipe = proc.stdout.take();
    let reader =
        thread::Builder::new()
            .name("media-output".into())
            .spawn(move || -> Result<Vec<u8>> {
                let mut out = Vec::new();
                pipe.context("Нет канала вывода медиаутилиты")?
                    .take(LIMIT + 1)
                    .read_to_end(&mut out)?;
                ensure!(
                    out.len() as u64 <= LIMIT,
                    "Слишком большой ответ медиаутилиты"
                );
                Ok(out)
            });
    let reader = match reader {
        Ok(handle) => handle,
        Err(e) => {
            terminate(&mut proc);
            return Err(e.into());
        }
    };
    let status: Result<_> = loop {
        match proc.try_wait() {
            Ok(Some(exit)) => break Ok(exit),
            Err(e) => break Err(e.into()),
            Ok(None) if t.elapsed() >= Duration::from_secs(timeout) => {
                break Err(anyhow::anyhow!("Истекло время проверки файла"));
            }
            Ok(None) => thread::sleep(Duration::from_millis(25)),
        }
    };
    if status.is_err() {
        terminate(&mut proc);
    }
    let out = reader
        .join()
        .map_err(|_| anyhow::anyhow!("Сбой чтения ответа медиаутилиты"))?;
    ensure!(
        status?.success(),
        "Не удалось прочитать или обработать медиафайл"
    );
    out
}
fn check(path: &Path, streams: Option<usize>) -> Result<f64> {
    // Exports release their packets before reaching this point. Let only one
    // decoder verify files at a time, independently of capture and muxing.
    static VERIFY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = VERIFY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let data = run(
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
        10,
    )?;
    let info: Value = serde_json::from_slice(&data)?;
    let len = info["format"]["duration"]
        .as_str()
        .unwrap_or("")
        .parse::<f64>()?;
    let list = info["streams"].as_array().context("Нет потоков")?;
    ensure!(
        len > 0.0 && len.is_finite() && list.iter().any(|x| x["codec_type"] == "video"),
        "Видеопоток пуст"
    );
    if let Some(n) = streams {
        ensure!(
            list.iter().filter(|x| x["codec_type"] == "audio").count() + 1 == n,
            "Не все аудиодорожки сохранились"
        );
    }
    for start in [0.0, (len - 1.0).max(0.0)] {
        run(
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
            15,
        )?;
        if len <= 1.0 {
            break;
        }
    }
    Ok(len)
}
pub fn metadata(p: &Path) -> Value {
    let j = p.with_extension("json");
    if fs::metadata(&j).is_ok_and(|m| m.len() < 2_000_000) {
        fs::read(j)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    } else {
        Value::Null
    }
}
fn move_new(src: &Path, dest: &Path) -> std::io::Result<()> {
    // MoveFileW never replaces an existing destination, including in an export race.
    unsafe extern "system" {
        fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    }
    let from: Vec<_> = src.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<_> = dest.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: two owned NUL-terminated paths survive the call.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn write_sidecar(video: &Path, meta: &Value) -> Result<()> {
    struct Temp<'a>(Option<&'a Path>);
    impl Drop for Temp<'_> {
        fn drop(&mut self) {
            if let Some(path) = self.0 {
                let _ = fs::remove_file(path);
            }
        }
    }
    let temp = video.with_extension("json.tmp");
    // Arm cleanup only after exclusive creation. A pre-existing file is never ours.
    let file = fs::File::create_new(&temp)?;
    let mut cleanup = Temp(Some(&temp));
    {
        // Close before cleanup, including on serialization/sync failure.
        let mut file = file;
        serde_json::to_writer_pretty(&mut file, meta)?;
        file.sync_all()?;
    }
    move_new(&temp, &video.with_extension("json"))?;
    cleanup.0 = None;
    Ok(())
}

fn publish(
    path: &Path,
    marks: &[i64],
    game: &str,
    streams: Option<usize>,
    saved: &str,
) -> Result<String> {
    let len = check(path, streams)?;
    let name = path
        .file_name()
        .context("Нет имени файла")?
        .to_string_lossy();
    let stem = name
        .strip_suffix(".partial.mp4")
        .context("Ожидался временный MP4")?;
    let filename = format!("{stem}.mp4");
    let p = path.with_file_name(&filename);
    move_new(path, &p).context("Не удалось переименовать файл. Исходник сохранён")?;
    let marks: Vec<f64> = marks
        .iter()
        .map(|t| (*t as f64 / US as f64).clamp(0.0, (len - 0.001).max(0.0)))
        .collect();
    let meta = json!({"name":filename,"duration":len,"marks":marks,"game":game,"date":Local::now().to_rfc3339()});
    let info = if let Err(e) = write_sidecar(&p, &meta) {
        log(&format!("Не удалось сохранить метки для {filename}: {e:#}"));
        " без меток"
    } else {
        ""
    };
    log(&format!("OK {len:.3}s {filename}"));
    let duration = format!("{len:.1}").replace('.', ",");
    Ok(format!("{saved}{info} · {duration} с"))
}
pub struct Job {
    pub dir: PathBuf,
    pub game: String,
    pub fps: i32,
    pub tracks: Vec<Track>,
}
impl Job {
    fn start(&self, tag: &str) -> Result<(Writer, PathBuf)> {
        let path = tmp(&self.dir, tag)?;
        let w = Writer::new(&path, &self.tracks, self.fps, false)?;
        Ok((w, path))
    }
    pub fn clip(&self, packets: Vec<Packet>, s: i64, marks: Vec<i64>) -> Result<String> {
        let expected: u64 = packets.iter().map(|p| p.data.bytes.len() as u64).sum();
        if let Some(free) = crate::native::free_space(&self.dir) {
            ensure!(
                free > expected + 2_000_000,
                "Недостаточно места в папке записей"
            );
        }
        ensure!(
            packets.iter().any(|x| x.idr()),
            "Нет доступного ключевого кадра"
        );
        let (mut w, path) = self.start("Clip")?;
        for p in packets {
            w.put(&p, p.t - s)?;
        }
        w.close()?;
        publish(
            &path,
            &marks,
            &self.game,
            Some(self.tracks.len()),
            "Клип сохранён",
        )
    }
    pub fn record(&self, rx: Receiver<Write>) -> Result<String> {
        const HEADROOM: u64 = 64 * 1024 * 1024;
        ensure!(
            crate::native::free_space(&self.dir).is_none_or(|bytes| bytes > HEADROOM),
            "Недостаточно места для начала записи"
        );
        let (mut w, path) = self.start("Session")?;
        let mut marks = vec![];
        let mut finish = false;
        for msg in rx {
            match msg {
                Write::Data(p, t) => {
                    if p.idr()
                        && t > 0
                        && crate::native::free_space(&self.dir).is_some_and(|x| x < HEADROOM)
                    {
                        w.close()?;
                        let ok = publish(
                            &path,
                            &marks,
                            &self.game,
                            Some(self.tracks.len()),
                            "Запись сохранена",
                        )?;
                        return Ok(format!("Мало места · {ok}"));
                    }
                    w.put(&p, t)?
                }
                Write::Mark(t) => marks.push(t),
                Write::Finish => {
                    finish = true;
                    break;
                }
            }
        }
        w.close()?;
        ensure!(
            finish,
            "Очередь записи переполнена. Частичный файл оставлен для восстановления"
        );
        publish(
            &path,
            &marks,
            &self.game,
            Some(self.tracks.len()),
            "Запись сохранена",
        )
    }
}
pub enum Write {
    Data(Packet, i64),
    Mark(i64),
    Finish,
}
pub type Results = Sender<Result<String>>;

// A power cut can leave the final mdat ending inside a NAL unit. FFmpeg may
// copy that damaged sample successfully. Expose only complete top-level boxes.
fn readable_prefix(src: &Path) -> Result<Option<u64>> {
    use std::io::{Seek, SeekFrom};
    let mut f = fs::File::open(src)?;
    let n = f.metadata()?.len();
    let (mut pos, mut end, mut has_moof) = (0u64, 0u64, false);
    for _ in 0..1_000_000 {
        if n - pos < 8 {
            break;
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 8];
        f.read_exact(&mut h)?;
        let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        if size == 1 {
            if n - pos < 16 {
                break;
            }
            let mut large = [0u8; 8];
            f.read_exact(&mut large)?;
            size = u64::from_be_bytes(large);
            if size < 16 {
                break;
            }
        }
        if size < 8 || size > n - pos {
            break;
        }
        pos += size;
        if &h[4..] == b"moof" {
            has_moof = true;
        }
        if has_moof && &h[4..] == b"mdat" {
            end = pos;
        }
    }
    if end > 0 && pos < n {
        return Ok(Some(end));
    }
    ensure!(pos == n || !has_moof, "Нет полностью записанных фрагментов");
    Ok(None)
}

pub fn remux(src: &Path, trim: Option<(f64, f64)>) -> Result<String> {
    let meta = metadata(src);
    let dst = tmp(
        src.parent().context("Нет каталога")?,
        if trim.is_some() { "Copy" } else { "Recovered" },
    )?;
    let mut cmd = tool("ffmpeg")?;
    cmd.args(["-nostdin", "-v", "error", "-y"]);
    let mut offset = 0.0;
    if let Some((a, b)) = trim {
        ensure!(
            a.is_finite() && b.is_finite() && a >= 0.0 && b > a,
            "Неверный интервал"
        );
        let v = run(
            tool("ffprobe")?
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-read_intervals",
                    &format!("{a:.6}%+#1"),
                    "-show_entries",
                    "packet=pts_time,flags",
                    "-of",
                    "json",
                ])
                .arg(src),
            10,
        )?;
        let key: Value = serde_json::from_slice(&v)?;
        offset = key["packets"][0]["pts_time"]
            .as_str()
            .unwrap_or("0")
            .parse::<f64>()?
            .max(0.);
        cmd.args(["-ss", &format!("{offset:.6}"), "-i"])
            .arg(src)
            .args(["-t", &format!("{:.6}", b - offset)]);
    } else if let Some(end) = readable_prefix(src)? {
        // subfile limits what avformat can see. No temporary copy of a long
        // recording, and the original file is always opened read-only.
        cmd.arg("-i")
            .arg(format!("subfile,,start,0,end,{end},,:{}", src.display()));
    } else {
        cmd.arg("-i").arg(src);
    }
    run(
        cmd.args([
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-movflags",
            "+faststart",
        ])
        .arg(&dst),
        600,
    )?;
    let marks: Vec<i64> = meta["marks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_f64())
        .filter(|&t| t >= offset && trim.is_none_or(|(_, e)| t < e))
        .map(|t| ((t - offset) * US as f64).round() as i64)
        .collect();
    publish(
        &dst,
        &marks,
        meta["game"].as_str().unwrap_or("VOID"),
        None,
        "Видео сохранено",
    )
}
pub fn gallery(dir: &Path) -> (Vec<Value>, Vec<PathBuf>, Vec<PathBuf>) {
    let mut paths = Vec::new();
    let mut partial = vec![];
    if let Ok(files) = fs::read_dir(dir) {
        for file in files.flatten() {
            let name = file.file_name();
            let n = name.to_string_lossy();
            if !n.starts_with("VOID_")
                || !n.ends_with(".mp4")
                || !file.file_type().is_ok_and(|f| f.is_file())
            {
                continue;
            }
            if n.ends_with(".partial.mp4") {
                partial.push(file.path())
            } else {
                paths.push(file.path())
            }
        }
    }
    paths.sort_unstable_by(|a, b| b.cmp(a));
    let clips=paths.iter().map(|p|{
        let meta=metadata(p);
        let date=p.metadata().and_then(|m|m.modified()).map(|v|DateTime::<Local>::from(v).to_rfc3339()).unwrap_or_default();
        let name=p.file_name().unwrap().to_string_lossy();
        let id=name.trim_end_matches(".mp4");
        json!({"id":id,"name":name,"game":meta["game"],"duration":meta["duration"].as_f64().unwrap_or(0.0),
                "date":date,"size":p.metadata().map_or(0,|m|m.len()),"marks":meta["marks"].as_array().cloned().unwrap_or_default(),
                "url":format!("https://clip.localhost/{id}")})
    }).collect();
    (clips, paths, partial)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mux_rejects_null_handles() {
        use std::ptr::{null, null_mut};
        // SAFETY: the C ABI explicitly rejects null handles and buffers without
        // reading them. These calls do not transfer any valid handle or data.
        unsafe {
            assert!(vr_new(null(), 60, 0).is_null());
            assert!(vr_add(null_mut(), 0, 1920, 1080, null(), 10) < 0);
            assert!(vr_header(null_mut()) < 0);
            assert!(vr_write(null_mut(), 0, 0, 16667, 1, null(), 4096) < 0);
            assert!(vr_close(null_mut()) < 0);
        }
    }

    #[test]
    fn sidecar_rollback_preserves_prior_files() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "void-meta-{}-{}",
            std::process::id(),
            crate::native::now()
        ));
        fs::create_dir(&dir)?;
        let video = dir.join("Клип с пробелами.mp4");
        let side = video.with_extension("json");
        let temp = video.with_extension("json.tmp");
        write_sidecar(&video, &json!({"n":1}))?;
        assert!(write_sidecar(&video, &json!({"n":2})).is_err());
        assert_eq!(metadata(&video)["n"], 1);
        assert!(!temp.exists());
        fs::write(&temp, b"other")?;
        assert!(write_sidecar(&video, &json!({"n":3})).is_err());
        assert_eq!(fs::read(&temp)?, b"other");
        fs::remove_file(temp)?;
        fs::remove_file(side)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn pipe_larger_than_windows_buffer() -> Result<()> {
        use std::io::Write;
        const MODE: &str = "VOID_TEST_CHILD_STDOUT";
        const BYTES: usize = 256 * 1024;
        // A second instance of this exact test acts as a standalone writer.
        if let Ok(mode) = std::env::var(MODE) {
            if mode == "slow" {
                thread::sleep(Duration::from_secs(3));
            } else {
                std::io::stdout().write_all(&vec![b'@'; BYTES])?;
            }
            return Ok(());
        }
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.creation_flags(0x0800_0000)
            .args([
                "--exact",
                "storage::tests::pipe_larger_than_windows_buffer",
                "--nocapture",
            ])
            .env(MODE, "write")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        let bytes = run(&mut cmd, 10)?;
        assert_eq!(bytes.iter().filter(|&&b| b == b'@').count(), BYTES);
        let timeout = run(cmd.env(MODE, "slow"), 0).unwrap_err();
        assert!(timeout.to_string().contains("Истекло время"));
        Ok(())
    }

    #[test]
    fn reject_empty_recording() {
        assert!(check(Path::new("missing-test-nofile.mp4"), Some(2)).is_err());
    }
    #[test]
    #[ignore = "requires an H264/AAC fixture in VOID_TEST_MEDIA"]
    fn copy_recover_collisions() -> Result<()> {
        let src = PathBuf::from(std::env::var("VOID_TEST_MEDIA")?);
        let _ = crate::TEST_DATA.set(src.parent().unwrap().join(".void-test"));
        let dir = src
            .parent()
            .unwrap()
            .join(format!("checks-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let stem = dir.join("VOID_Original.mp4");
        fs::copy(&src, &stem)?;
        fs::write(stem.with_extension("json"), br#"{"marks":[0.05,2.4,6.7]}"#)?;
        let original = fs::read(&stem)?;
        remux(&stem, Some((1.45, 3.8)))?;
        let copy = gallery(&dir).1.into_iter().find(|f| *f != stem).unwrap();
        let length = check(&copy, Some(3))?;
        assert!((2.3..=3.9).contains(&length));
        assert_eq!(metadata(&copy)["marks"].as_array().unwrap().len(), 1);
        assert_eq!(original, fs::read(&stem)?);
        let partial = dir.join("VOID_Original.partial.mp4");
        fs::copy(&copy, &partial)?;
        assert!(publish(&partial, &[], "test", Some(3), "Видео сохранено").is_err());
        assert_eq!(original, fs::read(&stem)?);
        let damaged = dir.join("VOID_Damaged.partial.mp4");
        run(
            tool("ffmpeg")?
                .arg("-i")
                .arg(&stem)
                .args([
                    "-map",
                    "0",
                    "-c",
                    "copy",
                    "-movflags",
                    "frag_keyframe+empty_moov",
                ])
                .arg(&damaged),
            30,
        )?;
        let n = fs::metadata(&damaged)?.len();
        fs::OpenOptions::new()
            .write(true)
            .open(&damaged)?
            .set_len(n - n / 5)?;
        remux(&damaged, None)?;
        assert_eq!(fs::metadata(&damaged)?.len(), n - n / 5);
        assert_eq!(gallery(&dir).1.len(), 3);
        Ok(())
    }
}
