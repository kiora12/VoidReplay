//! Exactly one component below the selected library. Never interpret a source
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

/// Gallery paths come directly from `read_dir`. Allow exactly the root or one
/// ordinary game subfolder. Check both the spelling and resolved location.
pub(super) fn library_file(root: &Path, path: &Path, partial: bool) -> Result<(), StorageError> {
    let invalid = || StorageError::msg("Запись не принадлежит выбранной папке VOID");
    let relative = path.strip_prefix(root).map_err(|_| invalid())?;
    if root.as_os_str().is_empty()
        || !(1..=2).contains(&relative.components().count())
        || !relative.components().all(|c| matches!(c, std::path::Component::Normal(_)))
        || !relative.file_name().is_some_and(|s| {
            let name = s.to_string_lossy();
            name.starts_with("VOID_")
                && name.ends_with(".mp4")
                && name.ends_with(".partial.mp4") == partial
                && !name.contains(':')
        })
    {
        return Err(invalid());
    }
    check_dir(root)?;
    check_file(path)?;
    if !path.canonicalize()?.starts_with(root.canonicalize()?) {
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

pub(super) fn scan(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut partials = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        if check_dir(&dir).is_err() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !ordinary(&meta) {
                continue;
            }
            if meta.is_dir() && dir == root {
                pending.push(entry.path());
            } else if meta.is_file() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("VOID_") && name.ends_with(".mp4") {
                    if name.ends_with(".partial.mp4") {
                        partials.push(entry.path());
                    } else {
                        files.push(entry.path());
                    }
                }
            }
        }
    }
    // VOID names start with the sortable creation timestamp. Never sort first
    // by game. Keep ties deterministic when two libraries have been merged.
    for paths in [&mut files, &mut partials] {
        paths.sort_unstable_by(|a, b| b.file_name().cmp(&a.file_name()).then_with(|| b.cmp(a)));
    }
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
        let hidden = zeta.join("sub");
        fs::create_dir(&hidden)?;
        let files = [
            root.join("VOID_2026-03.mp4"),
            alpha.join("VOID_2026-04.mp4"),
            zeta.join("VOID_2026-01.mp4"),
            zeta.join("VOID_2026-03.mp4"),
            hidden.join("VOID_2026-09.mp4"),
            alpha.join("other.mp4"),
            alpha.join("VOID_2026-08.partial.mp4"),
            root.join("VOID_2026-02.partial.mp4"),
        ];
        for file in &files {
            fs::write(file, b"")?;
        }
        let (clips, partials) = crate::gallery(&root);
        assert_eq!(clips.len(), 4);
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
        assert!(crate::check_clip_path(&root, &alpha.join("other.mp4")).is_err());
        assert_eq!(clips.first().map(|c| c.game.as_str()), Some("alpha"));
        assert_eq!(clips.last().map(|c| c.game.as_str()), Some("zeta"));
        assert_eq!(clips.iter().map(|c| &c.id).collect::<std::collections::HashSet<_>>().len(), 4);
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
        assert_eq!(scan(&root).0.as_slice(), std::slice::from_ref(&file));
        assert_eq!(scan(&link).0, Vec::<PathBuf>::new());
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
