//! Explicit, offline conversion of matched VOID pairs. Never run from a gallery
//! scan. Metadata and media are validated before the same-directory replacement.
use super::{StorageError, check, embed_verified, embedded, folders, legacy_bytes, parse_meta};
use chrono::DateTime;
use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
};

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        // Only created after a successful create_new, disarmed after rename.
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn verify_legacy(movie: &Path, payload: &[u8]) -> Result<f64, StorageError> {
    let bad = || StorageError::msg("Метаданные не соответствуют записи VOID");
    let meta = parse_meta(payload).ok_or_else(bad)?;
    let len = meta
        .get("duration")
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.)
        .ok_or_else(bad)?;
    let name = movie.file_name().and_then(|v| v.to_str()).ok_or_else(bad)?;
    if meta.get("name").and_then(serde_json::Value::as_str) != Some(name)
        || meta.get("game").and_then(serde_json::Value::as_str).is_none()
        || meta
            .get("date")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|s| DateTime::parse_from_rfc3339(s).is_err())
        || !meta.get("marks").and_then(serde_json::Value::as_array).is_some_and(|a| {
            a.iter().all(|m| m.as_f64().is_some_and(|t| t.is_finite() && t >= 0. && t <= len + 0.1))
        })
    {
        return Err(bad());
    }
    Ok(len)
}

fn open_original(path: &Path) -> Result<File, StorageError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Hold both originals against concurrent writes/deletion while staging.
        options.share_mode(1).custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.permissions().readonly() || !folders::ordinary(&meta) {
        return Err(StorageError::msg("Ожидался обычный доступный для записи файл"));
    }
    Ok(file)
}

fn same_prefix(movie: &File, copy: &Path, len: u64) -> Result<(), StorageError> {
    let mut original = movie;
    let mut staged = File::open(copy)?;
    let mut left = vec![0_u8; 256 * 1024];
    let mut right = vec![0_u8; left.len()];
    let mut remaining = len;
    while remaining > 0 {
        let n = usize::try_from(remaining).unwrap_or(usize::MAX).min(left.len());
        let (a, _) = left.split_at_mut(n);
        let (b, _) = right.split_at_mut(n);
        original.read_exact(a)?;
        staged.read_exact(b)?;
        if a != b {
            return Err(StorageError::msg("Копия отличается от исходного видео"));
        }
        remaining -= n as u64;
    }
    Ok(())
}

fn convert(movie: &Path, side: &Path) -> Result<(), StorageError> {
    let mut source = open_original(movie)?;
    let side_lock = open_original(side)?;
    let original = source.metadata()?;
    let payload = legacy_bytes(side)?;
    let len = verify_legacy(movie, &payload)?;
    let bytes = payload.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&payload);
    match embedded::read(movie)? {
        Some(found) if found != bytes => {
            return Err(StorageError::msg("Встроенные метки отличаются от соседнего JSON"));
        }
        Some(_) => {
            // Resume after an interruption between rename and sidecar removal.
            drop(source);
        }
        None => {
            let temp = movie.with_extension(format!("mp4.{}.migrating", std::process::id()));
            let mut out = File::create_new(&temp)?;
            let mut working = Staging(temp);
            let copied = io::copy(&mut source, &mut out);
            drop(out);
            if copied? != original.len() {
                return Err(StorageError::msg("Не удалось полностью скопировать MP4"));
            }
            embed_verified(&working.0, bytes)?;
            let actual = check(&working.0, None)?;
            if (actual - len).abs() > 0.25 {
                return Err(StorageError::msg("Длительность видео отличается от данных JSON"));
            }
            source.rewind()?;
            same_prefix(&source, &working.0, original.len())?;
            let times = FileTimes::new().set_modified(original.modified()?);
            #[cfg(windows)]
            let times = {
                use std::os::windows::fs::FileTimesExt;
                times.set_created(original.created()?)
            };
            let ready = OpenOptions::new().write(true).open(&working.0)?;
            ready.set_times(times)?;
            ready.sync_all()?;
            drop(ready);
            let current = folders::check_file(movie)?;
            if current.len() != original.len()
                || current.modified()? != original.modified()?
                || legacy_bytes(side)? != payload
            {
                return Err(StorageError::msg("Во время переноса исходные файлы изменились"));
            }
            drop(source);
            fs::rename(&working.0, movie)?;
            working.0.clear();
        }
    }
    let _verified_movie = open_original(movie)?;
    if embedded::read(movie)?.as_deref() != Some(bytes) || legacy_bytes(side)? != payload {
        return Err(StorageError::msg("Не удалось проверить метаданные после переноса"));
    }
    drop(side_lock);
    fs::remove_file(side)?;
    Ok(())
}

/// Convert only completed VOID movies with matching legacy metadata. A failed
/// item keeps its sidecar. Unrelated JSON files are never selected for removal.
pub fn migrate_metadata(root: &Path, log: impl Fn(&str)) -> Result<usize, StorageError> {
    folders::check_dir(root)?;
    let (movies, _) = folders::scan(root);
    let mut done = 0;
    let mut failed = 0;
    for entry in movies {
        let movie = entry.path;
        // A wider gallery must not widen the legacy migration scope.
        if !folders::legacy_movie(&movie)
            || movie.strip_prefix(root).map_or(true, |r| r.components().count() > 2)
        {
            continue;
        }
        let side = movie.with_extension("json");
        if !side.try_exists()? {
            continue;
        }
        match convert(&movie, &side) {
            Ok(()) => done += 1,
            Err(error) => {
                failed += 1;
                log(&format!("Перенос пропущен · {} · {error}", movie.display()));
            }
        }
    }
    if failed != 0 {
        return Err(StorageError::msg(format!(
            "Перенесено {done}, пропущено {failed}. Исходные JSON пропущенных файлов сохранены"
        )));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gallery, metadata, remux_in_library};
    use serde_json::json;

    fn scratch() -> Result<PathBuf, StorageError> {
        let path = std::env::temp_dir().join(format!(
            "void-migrate-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&path)?;
        Ok(path)
    }

    fn legacy(len: f64) -> Result<Vec<u8>, StorageError> {
        Ok(serde_json::to_vec_pretty(&json!({
            "name":"VOID_Test.mp4", "date":"2026-03-05T16:07:08+03:00",
            "duration":len, "marks":[0.05, 2.4, 6.7], "game":"Игра"
        }))?)
    }

    #[test]
    fn leave_unrelated_media_and_matching_json_untouched() -> Result<(), StorageError> {
        let dir = scratch()?;
        for name in ["Deadlock 27.mp4", "VOID_Capture.mkv", "a.mov", "recording.WebM"] {
            let movie = dir.join(name);
            let side = movie.with_extension("json");
            let payload = serde_json::to_vec(&json!({
                "name": name, "date": "2026-03-05T16:07:08+03:00",
                "duration": 12., "marks": [2.4], "game": "Игра"
            }))?;
            fs::write(&movie, b"foreign")?;
            fs::write(&side, &payload)?;
            assert_eq!(migrate_metadata(&dir, |_| {})?, 0);
            assert_eq!(fs::read(&movie)?, b"foreign");
            assert_eq!(fs::read(&side)?, payload);
            assert!(metadata(&movie).is_null());
            fs::remove_file(side)?;
            fs::remove_file(movie)?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn never_delete_unknown_or_invalid_sidecars() -> Result<(), StorageError> {
        let dir = scratch()?;
        let path = dir.join("VOID_Test.mp4");
        let side = path.with_extension("json");
        let custom = dir.join("settings.json");
        let partial = dir.join("VOID_Original.partial.mp4");
        let orphan = dir.join("VOID_Original.partial.json");
        for file in [&path, &custom, &partial, &orphan] {
            fs::write(file, b"unchanged")?;
        }
        let staging = path.with_extension(format!("mp4.{}.migrating", std::process::id()));
        for payload in [b"invalid".to_vec(), b"{}".to_vec(), legacy(12.)?] {
            fs::write(&side, &payload)?;
            assert!(migrate_metadata(&dir, |_| {}).is_err());
            assert_eq!(fs::read(&side)?, payload);
            assert!(!staging.exists());
        }
        for file in [&path, &custom, &partial, &orphan] {
            assert_eq!(fs::read(file)?, b"unchanged");
            fs::remove_file(file)?;
        }
        fs::remove_file(side)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires an H264/AAC fixture in VOID_TEST_MEDIA"]
    fn migrate_once_preserve_video_and_trim_embedded_marks() -> Result<(), StorageError> {
        let fixture = std::env::var_os("VOID_TEST_MEDIA")
            .ok_or_else(|| StorageError::msg("Нет видео для теста"))?;
        let root = scratch()?;
        let dir = folders::for_capture(&root, "Игра")?;
        let movie = dir.join("VOID_Test.mp4");
        let side = movie.with_extension("json");
        fs::copy(fixture, &movie)?;
        let original = fs::read(&movie)?;
        let mtime = fs::metadata(&movie)?.modified()?;
        let duration = check(&movie, None)?;
        let payload = legacy(duration)?;
        fs::write(&side, legacy(duration + 20.)?)?;
        assert!(migrate_metadata(&root, |_| {}).is_err());
        assert_eq!(fs::read(&movie)?, original);
        assert!(side.is_file());
        fs::write(&side, &payload)?;
        let before = metadata(&movie);
        assert_eq!(migrate_metadata(&root, |_| {})?, 1);
        assert_eq!(fs::metadata(&movie)?.modified()?, mtime);
        let converted = fs::read(&movie)?;
        assert!(converted.starts_with(&original));
        assert_eq!(converted.len(), original.len() + 24 + payload.len());
        assert!(!side.exists());
        assert_eq!(metadata(&movie), before);
        assert_eq!(migrate_metadata(&root, |_| {})?, 0);
        // Conflicting legacy data must never supersede the embedded data or be deleted.
        fs::write(&side, legacy(duration + 1.)?)?;
        assert!(migrate_metadata(&root, |_| {}).is_err());
        assert!(side.exists());
        assert_eq!(metadata(&movie), before);
        fs::write(&side, &payload)?;
        assert_eq!(migrate_metadata(&root, |_| {})?, 1);
        assert!(!side.exists());
        assert_eq!(fs::read(&movie)?, converted);
        let (clips, _) = gallery(&root);
        let item = clips.first().unwrap();
        assert_eq!(item.game, "Игра");
        assert_eq!(item.date, "2026-03-05T16:07:08+03:00");
        assert_eq!(item.marks, vec![0.05, 2.4, 6.7]);
        remux_in_library(&root, &movie, Some((1.45, 3.8)))?;
        let copy = gallery(&root).0.into_iter().find(|c| c.path != movie).unwrap();
        assert_eq!(copy.game, "Игра");
        assert_eq!(copy.marks.len(), 1);
        assert!(!copy.path.with_extension("json").exists());
        fs::remove_file(copy.path)?;
        fs::remove_file(movie)?;
        fs::remove_dir(dir)?;
        fs::remove_dir(root)?;
        Ok(())
    }
}
