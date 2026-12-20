//! Bounded traversal of the selected library. Never interpret a source
//! name, sidecar or window title as a path.
use crate::StorageError;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn process_folder(exe: &str) -> String {
    let leaf = exe.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let stem = leaf
        .len()
        .checked_sub(4)
        .and_then(|i| leaf.split_at_checked(i))
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case(".exe"))
        .map_or(leaf, |(stem, _)| stem);
    let clean: String = stem
        .chars()
        .take(80)
        .map(|c| match c {
            '<'
            | '>'
            | ':'
            | '"'
            | '/'
            | '\\'
            | '|'
            | '?'
            | '*'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '_',
            _ if c.is_control() => '_',
            _ => c,
        })
        .collect();
    let name = clean.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        return "Приложение".to_owned();
    }
    // Win32 also reserves device basenames with an extension, including the
    // superscript port-number spellings.
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let port = base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT"));
    if matches!(base.as_str(), "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$")
        || port.is_some_and(|s| {
            matches!(s, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        })
    {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

pub(super) fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

pub(super) fn check_dir(path: &Path) -> Result<(), StorageError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && ordinary(&meta) {
        return Ok(());
    }
    Err(StorageError::msg("Папка записей недоступна или является ссылкой"))
}

pub(super) fn check_file(path: &Path) -> Result<fs::Metadata, StorageError> {
    check_dir(path.parent().ok_or_else(|| StorageError::msg("Нет каталога"))?)?;
    let meta = fs::symlink_metadata(path)?;
    if meta.is_file() && ordinary(&meta) {
        return Ok(meta);
    }
    Err(StorageError::msg("Запись недоступна или является ссылкой"))
}

pub(super) fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

pub(super) fn legacy_movie(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "mp4")
        && path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("VOID_") && !s.ends_with(".partial"))
}

fn movie(path: &Path, partial: bool) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else { return false };
    if name.contains(':') || name.starts_with('.') {
        return false;
    }
    if partial {
        return name.starts_with("VOID_") && name.ends_with(".partial.mp4");
    }
    if path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(".partial")) {
        return false;
    }
    matches!(
        extension(path).as_str(),
        "mp4"
            | "webm"
            | "mkv"
            | "mov"
            | "m4v"
            | "avi"
            | "ts"
            | "mts"
            | "m2ts"
            | "wmv"
            | "asf"
            | "mpg"
            | "mpeg"
            | "mpe"
            | "m2v"
            | "vob"
            | "ogv"
            | "flv"
            | "f4v"
            | "3gp"
            | "3g2"
            | "mxf"
            | "divx"
            | "qt"
            | "hevc"
            | "h264"
    )
}

fn depth_limit(root: &Path) -> usize {
    if root.parent().is_none() { 1 } else { 3 }
}

fn visible_entry(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // The root of a drive can itself have these flags; only filter its children.
        if meta.file_attributes() & (0x2 | 0x4) != 0 {
            return false;
        }
    }
    ordinary(meta)
}

fn allowed_folder(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    !name.starts_with(['.', '$'])
        && !name.contains(':')
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "windows"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "system volume information"
                | "recovery"
                | "appdata"
                | "perflogs"
        )
}

/// Resolve only ordinary files below the selected library. The very same
/// depth, visibility and extension checks apply to IPC and the gallery.
pub(super) fn library_file(root: &Path, path: &Path, partial: bool) -> Result<(), StorageError> {
    let invalid = || StorageError::msg("Запись не принадлежит выбранной папке VOID");
    let relative = path.strip_prefix(root).map_err(|_| invalid())?;
    if root.as_os_str().is_empty()
        || !(1..=depth_limit(root) + 1).contains(&relative.components().count())
        || !relative.components().all(|c| matches!(c, std::path::Component::Normal(_)))
        || !movie(relative, partial)
    {
        return Err(invalid());
    }
    check_dir(root)?;
    let mut current = root.to_path_buf();
    for component in relative.parent().ok_or_else(invalid)? {
        current.push(component);
        let meta = fs::symlink_metadata(&current)?;
        if !allowed_folder(component) || !meta.is_dir() || !visible_entry(&meta) {
            return Err(invalid());
        }
    }
    if !visible_entry(&check_file(path)?) || !path.canonicalize()?.starts_with(root.canonicalize()?)
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn for_capture(root: &Path, exe: &str) -> Result<PathBuf, StorageError> {
    fs::create_dir_all(root)?;
    check_dir(root)?;
    let dir = root.join(process_folder(exe));
    if let Err(e) = fs::create_dir(&dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    // Validate the existing entry even when two exporters raced to create it.
    check_dir(&dir)?;
    Ok(dir)
}

pub(super) struct Movie {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

pub(super) fn scan(root: &Path) -> (Vec<Movie>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut partials = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    let limit = depth_limit(root);
    while let Some((dir, depth)) = pending.pop() {
        if check_dir(&dir).is_err() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // On Windows DirEntry provides the size, timestamps and attributes
            // from the enumeration itself, without reopening each video.
            let Ok(meta) = entry.metadata() else { continue };
            if !visible_entry(&meta) {
                continue;
            }
            if meta.is_dir() && depth < limit && allowed_folder(&entry.file_name()) {
                pending.push((entry.path(), depth + 1));
            } else if meta.is_file() {
                let path = entry.path();
                if movie(&path, true) {
                    partials.push(path);
                } else if movie(&path, false) {
                    files.push(Movie { path, size: meta.len(), modified: meta.modified().ok() });
                }
            }
        }
    }
    files.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.path.file_name().cmp(&a.path.file_name()))
            .then_with(|| b.path.cmp(&a.path))
    });
    partials.sort_unstable_by(|a, b| b.file_name().cmp(&a.file_name()).then_with(|| b.cmp(a)));
    (files, partials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_labels_are_single_win32_components() {
        for (src, expected) in [
            (r"C:\Games\Deadlock\deadlock.EXE", "deadlock"),
            ("../sub/Русская игра.exe", "Русская игра"),
            ("Рабочий стол", "Рабочий стол"),
            ("..", "Приложение"),
            ("...exe", "Приложение"),
            ("AUX.log.EXE", "_AUX.log"),
            ("con .tmp.exe", "_con .tmp"),
            ("COM¹.exe", "_COM¹"),
            ("LPT9.exe", "_LPT9"),
            ("game:ads?.exe", "game_ads_"),
            ("game. .exe", "game"),
            ("a\0b.exe", "a_b"),
        ] {
            let result = process_folder(src);
            assert_eq!(result, expected);
            assert_eq!(Path::new(&result).components().count(), 1);
        }
        assert_eq!(process_folder(&"Ж".repeat(1000)).chars().count(), 80);
    }

    #[test]
    #[ignore = "read-only aggregate listing of the optional VOID_TEST_LIBRARY folder"]
    fn scan_external_library() {
        let Some(dir) = std::env::var_os("VOID_TEST_LIBRARY").filter(|v| !v.is_empty()) else {
            return;
        };
        let start = std::time::Instant::now();
        let root = Path::new(&dir);
        let (videos, partials) = scan(root);
        let mut formats = std::collections::BTreeMap::new();
        let mut nested = 0;
        for item in &videos {
            *formats.entry(extension(&item.path)).or_insert(0_usize) += 1;
            nested += usize::from(item.path.parent() != Some(root));
        }
        eprintln!(
            "Library count={} subfolders={} partials={} formats={formats:?} elapsed={:?}",
            videos.len(),
            nested,
            partials.len(),
            start.elapsed()
        );
    }

    #[test]
    fn scan_respects_depth_and_ignores_hidden_and_system_subtrees() -> Result<(), StorageError> {
        let root = std::env::temp_dir().join(format!(
            "void-scan-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let deep = root.join("Видео").join("Сессии").join("Декабрь");
        let deeper = deep.join("архив");
        let system = root.join("System Volume Information");
        let hidden = root.join(".cache");
        for dir in [&deeper, &system, &hidden] {
            fs::create_dir_all(dir)?;
        }
        let valid = deep.join("Обычное имя, 123.MkV");
        fs::write(&valid, b"not opened during enumeration")?;
        let excluded = [
            deeper.join("deep.mp4"),
            system.join("system.mov"),
            hidden.join("hidden.webm"),
            root.join("not-video.json"),
            root.join("skip.partial.webm"),
            root.join("audio.mp3"),
        ];
        for item in &excluded {
            fs::write(item, b"ignored")?;
            assert!(library_file(&root, item, false).is_err());
        }
        let (clips, unfinished) = crate::gallery(&root);
        assert_eq!(unfinished.len(), 0);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips.first().map(|c| &c.path), Some(&valid));
        library_file(&root, &valid, false)?;
        #[cfg(windows)]
        assert_eq!(depth_limit(Path::new("G:\\")), 1);
        for item in excluded {
            fs::remove_file(item)?;
        }
        fs::remove_file(valid)?;
        for dir in [&deeper, &system, &hidden, &deep] {
            fs::remove_dir(dir)?;
        }
        fs::remove_dir(root.join("Видео").join("Сессии"))?;
        fs::remove_dir(root.join("Видео"))?;
        fs::remove_dir(root)?;
        Ok(())
    }

    #[test]
    fn demuxer_extensions_are_case_insensitive() {
        for name in [
            "example.MP4",
            "a.webm",
            "b.mkv",
            "film.mov",
            "a.m4v",
            "b.avi",
            "tv.TS",
            "film.m2ts",
            "серия 24.MPEG",
            "record.wmv",
            "old.flv",
        ] {
            assert!(movie(Path::new(name), false));
            assert!(!movie(Path::new(name), true));
        }
        for name in ["album.m3u8", "run.cmd", "settings.json", "hidden:clip.mp4", ".hidden.mov"] {
            assert!(!movie(Path::new(name), false));
        }
    }

    #[test]
    fn mixed_library_and_partials_use_global_order() -> Result<(), StorageError> {
        let root = std::env::temp_dir().join(format!(
            "void-mixed-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&root)?;
        let alpha = for_capture(&root, "alpha.exe")?;
        assert_eq!(for_capture(&root, "alpha.exe")?, alpha);
        let zeta = for_capture(&root, "zeta.exe")?;
        let hidden = zeta.join(".hidden");
        fs::create_dir(&hidden)?;
        let files = [
            root.join("VOID_2026-03.mp4"),
            alpha.join("VOID_2026-04.mp4"),
            zeta.join("VOID_2026-01.mp4"),
            zeta.join("VOID_2026-03.mp4"),
            hidden.join("VOID_2026-09.mp4"),
            alpha.join("other.mp4"),
            alpha.join("other.WebM"),
            zeta.join("тест MOV.MOV"),
            alpha.join("VOID_2026-08.partial.mp4"),
            root.join("VOID_2026-02.partial.mp4"),
        ];
        for file in &files {
            fs::write(file, b"")?;
        }
        let (clips, partials) = crate::gallery(&root);
        assert_eq!(clips.len(), 7);
        for clip in &clips {
            crate::check_clip_path(&root, &clip.path)?;
        }
        for pending in &partials {
            assert!(crate::check_clip_path(&root, pending).is_err());
            library_file(&root, pending, true)?;
        }
        assert!(crate::check_clip_path(&root, &hidden.join("VOID_2026-09.mp4")).is_err());
        assert!(crate::check_clip_path(&alpha, &zeta.join("VOID_2026-01.mp4")).is_err());
        assert!(crate::check_clip_path(&alpha, &alpha.join("../zeta/VOID_2026-01.mp4")).is_err());
        crate::check_clip_path(&root, &alpha.join("other.mp4"))?;
        assert!(clips.iter().any(|c| c.game == "alpha"));
        assert!(clips.iter().any(|c| c.game == "zeta"));
        assert_eq!(clips.iter().map(|c| &c.id).collect::<std::collections::HashSet<_>>().len(), 7);
        assert_eq!(
            partials,
            [alpha.join("VOID_2026-08.partial.mp4"), root.join("VOID_2026-02.partial.mp4")]
        );
        assert!(for_capture(&root, "VOID_2026-03.mp4.exe").is_err());
        assert!(crate::tmp(&root, "../escape").is_err());
        for file in &files {
            fs::remove_file(file)?;
        }
        for dir in [&hidden, &alpha, &zeta, &root] {
            fs::remove_dir(dir)?;
        }
        Ok(())
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn linked_game_folder_is_never_followed() -> Result<(), StorageError> {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as link_dir;
        let root = std::env::temp_dir().join(format!(
            "void-link-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&root)?;
        let link = root.join("redirect");
        if let Err(e) = link_dir(&root, &link) {
            fs::remove_dir(&root)?;
            // Some Windows installations require elevated symlink permissions.
            if cfg!(windows) && e.raw_os_error() == Some(1314) {
                return Ok(());
            }
            return Err(e.into());
        }
        let file = root.join("VOID_legacy.mp4");
        fs::write(&file, b"")?;
        assert!(for_capture(&root, "redirect.exe").is_err());
        let found = scan(&root).0;
        assert_eq!(found.len(), 1);
        assert_eq!(found.first().map(|m| &m.path), Some(&file));
        assert_eq!(scan(&link).0.len(), 0);
        assert!(check_file(&link.join("VOID_legacy.mp4")).is_err());
        #[cfg(windows)]
        fs::remove_dir(link)?;
        #[cfg(unix)]
        fs::remove_file(link)?;
        fs::remove_file(file)?;
        fs::remove_dir(root)?;
        Ok(())
    }
}
