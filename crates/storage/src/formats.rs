//! Native recording always finishes as a checked H.264/AAC MP4 first.
//! Optional exports run on an existing background writer, never on capture/UI.
use super::{
    CopyOutput, StorageError, check, embed_verified, folders, free_space, move_file_no_replace,
    run_command, tool,
};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    sync::{Mutex, PoisonError},
    time::Duration,
};

static VP9: Mutex<()> = Mutex::new(());
const RESERVE: u64 = 64 * 1024 * 1024;
const MAX_TAG: usize = 24 * 1024;

// Matroska stores the custom UTF-8 field as a global SimpleTag. Read only
// the small prefix FFmpeg writes before the first Cluster. Never scan frames.
fn vint(input: &[u8], id: bool) -> Option<(u64, &[u8])> {
    let (&first, tail) = input.split_first()?;
    let extra = usize::try_from(first.leading_zeros()).ok()?;
    if extra >= 8 || (id && extra >= 4) {
        return None;
    }
    let top = if id { first } else { first & (0x7f >> extra) };
    let (bytes, rest) = tail.split_at_checked(extra)?;
    Some((bytes.iter().fold(u64::from(top), |n, &b| (n << 8) | u64::from(b)), rest))
}

fn element(mut input: &[u8], wanted: u64) -> Option<&[u8]> {
    while !input.is_empty() {
        let (id, rest) = vint(input, true)?;
        let (length, rest) = vint(rest, false)?;
        let n = usize::try_from(length).ok()?;
        if id == 0x1f43_b675 {
            break; // Cluster
        }
        if id == wanted {
            // The Segment normally extends well beyond the read window.
            return rest.get(..if id == 0x1853_8067 { n.min(rest.len()) } else { n });
        }
        input = rest.get(n..)?;
    }
    None
}

fn decode_tags(prefix: &[u8]) -> Option<&[u8]> {
    let segment = element(prefix, 0x1853_8067)?;
    let tags = element(segment, 0x1254_c367)?;
    let global = element(tags, 0x7373)?;
    let tag = element(global, 0x67c8)?;
    if element(tag, 0x45a3)? != b"VOID_REPLAY" {
        return None;
    }
    element(tag, 0x4487).filter(|n| n.len() <= MAX_TAG)
}

pub(super) fn tag(path: &Path) -> Option<Vec<u8>> {
    folders::check_file(path).ok()?;
    let mut prefix = Vec::new();
    File::open(path).ok()?.take(64 * 1024).read_to_end(&mut prefix).ok()?;
    decode_tags(&prefix).map(<[u8]>::to_vec)
}

fn convert(
    source: &Path,
    dest: &Path,
    format: &str,
    payload: &str,
    streams: Option<usize>,
    seconds: f64,
) -> Result<(), StorageError> {
    let webm = format == "webm" && folders::extension(source) == "mp4";
    let _encoder = webm.then(|| VP9.lock().unwrap_or_else(PoisonError::into_inner));
    let bytes = folders::check_file(source)?.len();
    if free_space(source).is_some_and(|free| free <= bytes.saturating_add(RESERVE)) {
        return Err(StorageError::msg("Недостаточно места для второй копии"));
    }
    let mut cmd = tool("ffmpeg")?;
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-y",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        super::INPUT_FORMATS,
        "-threads",
        "2",
        "-i",
    ])
    .arg(source)
    .args(["-map", "0:v:0", "-map", "0:a?", "-map_metadata", "-1", "-map_chapters", "-1"]);
    if webm {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
            cmd.creation_flags(CREATE_NO_WINDOW | IDLE_PRIORITY_CLASS);
        }
        cmd.args([
            "-c:v",
            "libvpx-vp9",
            "-threads:v",
            "2",
            "-row-mt",
            "1",
            "-deadline",
            "realtime",
            "-cpu-used",
            "6",
            "-crf",
            "27",
            "-b:v",
            "0",
            "-c:a",
            "libopus",
            "-b:a",
            "160k",
            "-threads:a",
            "1",
        ]);
    } else {
        cmd.args(["-c", "copy"]);
    }
    if format == "mov" {
        cmd.args(["-f", "mov", "-movflags", "+faststart"]);
    } else {
        // Leave headroom for Windows' command-line limit. Large metadata
        // remains embedded in the verified MP4 if it cannot be transferred.
        if payload.len() > MAX_TAG {
            return Err(StorageError::msg("Слишком большой список меток"));
        }
        cmd.arg("-metadata")
            .arg(format!("VOID_REPLAY={payload}"))
            .args(["-f", if format == "webm" { "webm" } else { "matroska" }]);
    }
    let path = dest.with_extension(format!("{format}.converting"));
    File::create_new(&path)?;
    let mut output = CopyOutput { path, pending: true };
    let timeout = if webm {
        Duration::from_secs_f64(seconds.mul_add(30., 120.).clamp(300., 86_400.))
    } else {
        Duration::from_mins(30)
    };
    run_command(cmd.arg(&output.path), timeout)?;
    if format == "mov" {
        embed_verified(&output.path, payload.as_bytes())?;
    } else if tag(&output.path).as_deref() != Some(payload.as_bytes()) {
        return Err(StorageError::msg("Не удалось проверить метки контейнера"));
    }
    let duration = check(&output.path, streams)?;
    if (seconds - duration).abs() > 0.3 {
        return Err(StorageError::msg("Длительность видео изменилась"));
    }
    File::options().write(true).open(&output.path)?.sync_all()?;
    move_file_no_replace(&output.path, dest)?;
    output.pending = false;
    Ok(())
}

fn confirm_output(path: &Path) -> Result<(), StorageError> {
    let file = File::open(path)?;
    let stat = file.metadata()?;
    if !stat.is_file() || stat.len() == 0 {
        return Err(StorageError::msg("Не удалось подтвердить сохранение видео"));
    }
    Ok(())
}

#[test]
fn a_missing_or_empty_file_cannot_trigger_success() -> Result<(), StorageError> {
    let path = std::env::temp_dir().join(format!("void-final-check-{}.mp4", std::process::id()));
    let empty = File::create_new(&path)?;
    assert!(confirm_output(&path).is_err());
    drop(empty);
    fs::remove_file(&path)?;
    assert!(confirm_output(&path).is_err());
    Ok(())
}

pub(super) fn publish(
    partial: &Path,
    mp4: &Path,
    format: &str,
    mut meta: Value,
    streams: Option<usize>,
    seconds: f64,
) -> Result<String, StorageError> {
    let original_mp4 = folders::extension(partial) == "mp4";
    if original_mp4 {
        embed_verified(partial, &serde_json::to_vec(&meta)?)?;
    }
    let mut warning = String::new();
    if matches!(format, "mkv" | "webm" | "mov") {
        let dest = mp4.with_extension(format);
        let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if let Some(value) = meta.get_mut("name") {
            *value = Value::String(name.to_owned());
        }
        let payload = serde_json::to_string(&meta)?;
        match convert(partial, &dest, format, &payload, streams, seconds) {
            Ok(()) => {
                confirm_output(&dest)?;
                // Both paths are our own unpublished/staged files. The user's
                // source of a trim or recovery is never passed as partial.
                let extra = if fs::remove_file(partial).is_ok() {
                    ""
                } else {
                    " · временная копия осталась на диске"
                };
                return Ok(format!("Видео сохранено · {seconds:.1} с · {format}{extra}"));
            }
            Err(err) if original_mp4 => {
                warning = format!(" · MP4 вместо {format} · {err}");
            }
            Err(err) => return Err(err),
        }
    }
    if !original_mp4 {
        return Err(StorageError::msg("Неподдерживаемый тип экспорта"));
    }
    move_file_no_replace(partial, mp4)
        .map_err(|_| StorageError::msg("Не удалось переименовать файл. Исходник сохранён"))?;
    confirm_output(mp4)?;
    Ok(format!("Видео сохранено · {seconds:.1} с{warning}"))
}
