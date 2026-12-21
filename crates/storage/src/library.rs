//! User-initiated storage tools. The only media mutation is a no-replace
//! move between the chosen library and its sibling tree under .void-trash.
use crate::{StorageError, embedded, folders, formats, parse_meta};
use std::{
    collections::HashMap,
    fs,
    hash::{DefaultHasher, Hasher},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use void_core::{
    ClipInfo,
    library::{Entry, Inventory, Preferences},
};
use void_platform_win::move_file_no_replace;

const BIN: &str = ".void-trash";
const BLOCK: usize = 128 * 1024;
type Result<T> = std::result::Result<T, StorageError>;

fn check_root(root: &Path) -> Result<()> {
    if !root.is_absolute()
        || root.to_str().is_none()
        || root
            .components()
            .any(|c| c == Component::ParentDir || c.as_os_str().eq_ignore_ascii_case(BIN))
    {
        return Err(StorageError::msg("Выберите обычную папку записей вне корзины VOID"));
    }
    folders::check_dir(root)
}

pub fn trash_folder(root: &Path) -> Result<PathBuf> {
    check_root(root)?;
    let path = root.join(BIN);
    folders::check_dir(&path)?;
    Ok(path)
}

fn check_pending(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(StorageError::msg("Проверка отменена"))
    } else {
        Ok(())
    }
}

fn owned(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|v| v.to_str()) else { return false };
    if !name.starts_with("VOID_") || path.with_extension("json").try_exists().unwrap_or(true) {
        return false;
    }
    // Neither a filename nor an adjacent JSON file proves that this is ours.
    // Copies can carry the original filename in their embedded metadata.
    let data = match folders::extension(path).as_str() {
        "mp4" | "mov" => embedded::read(path).ok().flatten(),
        "webm" | "mkv" => formats::tag(path),
        _ => None,
    };
    let Some(meta) = data.and_then(|v| parse_meta(&v)) else { return false };
    meta.get("name").and_then(serde_json::Value::as_str).is_some_and(|s| s.starts_with("VOID_"))
        && meta
            .get("duration")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|d| d.is_finite() && d > 0.)
        && meta
            .get("date")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
}

fn inspect(root: &Path, path: &Path) -> Result<Entry> {
    folders::library_file(root, path, false)?;
    let relative = path.strip_prefix(root).map_err(|_| StorageError::msg("Другая папка"))?;
    if relative.to_str().is_none() || !owned(path) {
        return Err(StorageError::msg(
            "Доступны только готовые записи VOID со встроенными метками",
        ));
    }
    let meta = folders::check_file(path)?;
    Ok(Entry {
        relative: relative.into(),
        modified: meta.modified()?,
        bytes: meta.len(),
        duplicate_of: None,
    })
}

/// Reuse the gallery's file list. Do not traverse unrelated folders twice,
/// in particular when the user selected the root of an entire drive.
pub fn inventory(root: &Path, clips: &[ClipInfo], cancel: &AtomicBool) -> Result<Inventory> {
    check_pending(cancel)?;
    check_root(root)?;
    let mut list = Inventory { root: root.into(), ..Inventory::default() };
    for clip in clips {
        check_pending(cancel)?;
        if clip.name.starts_with("VOID_")
            && let Ok(entry) = inspect(root, &clip.path)
        {
            list.bytes = list.bytes.saturating_add(entry.bytes);
            list.files.push(entry);
        }
    }
    list.files.sort_by_key(|v| v.modified);
    if root.join(BIN).try_exists()? {
        let bin = trash_folder(root)?;
        for file in folders::scan(&bin).0 {
            check_pending(cancel)?;
            if let Ok(entry) = inspect(&bin, &file.path) {
                list.trash_bytes = list.trash_bytes.saturating_add(entry.bytes);
                list.trash.push(entry);
            }
        }
    }
    Ok(list)
}

fn unchanged(root: &Path, entry: &Entry) -> Result<PathBuf> {
    let path = root.join(&entry.relative);
    let current = inspect(root, &path)?;
    if entry.relative != current.relative
        || entry.bytes != current.bytes
        || entry.modified != current.modified
    {
        return Err(StorageError::msg("Запись изменилась. Обновите список."));
    }
    Ok(path)
}

fn fingerprint(path: &Path, cancel: &AtomicBool, block: &mut [u8]) -> Result<u64> {
    let mut file = fs::File::open(path)?;
    let mut hash = DefaultHasher::new();
    loop {
        check_pending(cancel)?;
        let n = file.read(block)?;
        if n == 0 {
            return Ok(hash.finish());
        }
        if let Some(chunk) = block.get(..n) {
            hash.write(chunk);
        }
    }
}

/// A hash only narrows down candidates. Only an exact byte comparison
/// permits calling a file a duplicate.
fn identical(first: &Path, second: &Path, cancel: &AtomicBool) -> Result<bool> {
    let (mut left, mut right) = (fs::File::open(first)?, fs::File::open(second)?);
    let (mut x, mut y) = (vec![0; BLOCK], vec![0; BLOCK]);
    loop {
        check_pending(cancel)?;
        let n = left.read(&mut x)?;
        if n == 0 {
            return Ok(right.read(&mut y)? == 0);
        }
        if let (Some(a), Some(b)) = (x.get(..n), y.get_mut(..n)) {
            right.read_exact(b)?;
            if a != b {
                return Ok(false);
            }
        }
    }
}

pub fn find_duplicates(
    list: &mut Inventory,
    prefs: &Preferences,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut counts = HashMap::<u64, usize>::new();
    for entry in &mut list.files {
        *counts.entry(entry.bytes).or_default() += 1;
        entry.duplicate_of = None;
    }
    let mut groups = HashMap::<(u64, u64), Vec<PathBuf>>::new();
    let mut block = vec![0; BLOCK];
    // Keep a favorite whenever a group contains one. Avoid reading files
    // whose sizes are unique, even when they are multi-hour recordings.
    for priority in [true, false] {
        for entry in &mut list.files {
            check_pending(cancel)?;
            if counts.get(&entry.bytes) == Some(&1)
                || prefs.favorite(&list.root.join(&entry.relative)) != priority
            {
                continue;
            }
            let path = unchanged(&list.root, entry)?;
            let hash = fingerprint(&path, cancel, &mut block)?;
            let candidates = groups.entry((entry.bytes, hash)).or_default();
            for other in candidates.iter() {
                let original = list.root.join(other);
                folders::library_file(&list.root, &original, false)?;
                if identical(&path, &original, cancel)? {
                    entry.duplicate_of = Some(other.clone());
                    break;
                }
            }
            if entry.duplicate_of.is_none() {
                candidates.push(entry.relative.clone());
            }
        }
    }
    list.verified = true;
    Ok(())
}

fn create_child(dir: &Path) -> Result<()> {
    if let Err(e) = fs::create_dir(dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    folders::check_dir(dir)
}

/// Move exactly the entry the user confirmed, preserving its relative path.
/// The trash is never purged by VOID, including at startup and uninstall.
pub fn relocate(
    list: &mut Inventory,
    prefs: &Preferences,
    entry: &Entry,
    restore: bool,
) -> Result<()> {
    check_root(&list.root)?;
    let bin = list.root.join(BIN);
    let active = list.root.join(&entry.relative);
    if !restore && prefs.favorite(&active) {
        return Err(StorageError::msg("Избранное защищено. Сначала снимите отметку."));
    }
    let (source, target, from, to) = if restore {
        (&bin, &list.root, &mut list.trash, &mut list.files)
    } else {
        (&list.root, &bin, &mut list.files, &mut list.trash)
    };
    let index = from
        .iter()
        .position(|v| v == entry)
        .ok_or_else(|| StorageError::msg("Обновите список записей"))?;
    let src = unchanged(source, entry)?;
    if !restore {
        create_child(&bin)?;
    }
    let mut dst = target.clone();
    let parent = entry.relative.parent().ok_or_else(|| StorageError::msg("Нет папки"))?;
    for component in parent.components() {
        let Component::Normal(folder) = component else {
            return Err(StorageError::msg("Некорректная подпапка"));
        };
        dst.push(folder);
        create_child(&dst)?;
    }
    dst.push(entry.relative.file_name().ok_or_else(|| StorageError::msg("Нет имени"))?);
    if dst.try_exists()? || dst.with_extension("json").try_exists()? {
        return Err(StorageError::msg("В папке уже есть файл с таким именем. Замена отменена."));
    }
    move_file_no_replace(&src, &dst)?;
    let mut moved = from.remove(index);
    moved.duplicate_of = None;
    to.push(moved);
    if restore {
        list.files.sort_by_key(|v| v.modified);
        list.bytes = list.bytes.saturating_add(entry.bytes);
        list.trash_bytes = list.trash_bytes.saturating_sub(entry.bytes);
        list.verified = false;
    } else {
        list.bytes = list.bytes.saturating_sub(entry.bytes);
        list.trash_bytes = list.trash_bytes.saturating_add(entry.bytes);
        for item in &mut list.files {
            if item.duplicate_of.as_ref() == Some(&entry.relative) {
                item.duplicate_of = None;
                list.verified = false;
            }
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{sync::atomic::AtomicUsize, time::SystemTime};

    struct Scratch(PathBuf);

    impl Scratch {
        fn create() -> Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "void-shelf-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // Only a private directory successfully created by this invocation.
            if self.0.parent() == Some(std::env::temp_dir().as_path()) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    fn sample(dir: &Path) -> Result<PathBuf> {
        let game = dir.join("Игра");
        fs::create_dir(&game)?;
        let path = game.join("VOID_first.mp4");
        fs::write(&path, b"\0\0\0\x10ftypisom\0\0\0\0\0\0\0\x09moovX\0\0\0\x0cmdatdata")?;
        embedded::append(
            &path,
            br#"{"name":"VOID_first.mp4","duration":12.5,"date":"2026-03-01T12:00:00+03:00"}"#,
        )?;
        Ok(path)
    }

    fn scan(dir: &Path) -> Result<Inventory> {
        inventory(dir, &crate::gallery(dir).0, &AtomicBool::new(false))
    }

    #[test]
    fn no_analysis_writes_or_automatic_trash_and_no_external_files() -> Result<()> {
        let root = Scratch::create()?;
        let original = sample(&root.0)?;
        fs::write(root.0.join("NVIDIA.webm"), b"foreign")?;
        fs::write(root.0.join("VOID_fake.mp4"), b"foreign")?;
        fs::write(root.0.join("VOID_fake.json"), b"{}")?;
        fs::copy(&original, root.0.join("VOID_unfinished.partial.mp4"))?;
        let list = scan(&root.0)?;
        assert_eq!(list.files.len(), 1);
        assert_eq!(list.bytes, fs::metadata(&original)?.len());
        assert!(!root.0.join(BIN).exists());
        assert!(inventory(&root.0, &[], &AtomicBool::new(true)).is_err());
        Ok(())
    }

    #[test]
    fn duplicates_are_exact_and_prefer_favorites() -> Result<()> {
        let root = Scratch::create()?;
        let original = sample(&root.0)?;
        let favorite = root.0.join("VOID_favorite.mp4");
        fs::copy(&original, &favorite)?;
        let other = root.0.join("VOID_other.mp4");
        let mut bytes = fs::read(&original)?;
        if let Some(byte) = bytes.get_mut(33) {
            *byte ^= 1;
        }
        fs::write(&other, bytes)?;
        let mut prefs = Preferences::default();
        prefs.set_favorite(&favorite, true);
        let mut list = scan(&root.0)?;
        assert!(!list.verified && list.files.len() == 3);
        assert!(find_duplicates(&mut list, &prefs, &AtomicBool::new(true)).is_err());
        find_duplicates(&mut list, &prefs, &AtomicBool::new(false))?;
        assert!(list.verified);
        assert_eq!(list.files.iter().filter(|v| v.duplicate_of.is_some()).count(), 1);
        let dup = inspect(&root.0, &original)?;
        assert!(list.files.iter().any(|e| e.relative == dup.relative
            && e.duplicate_of.as_deref() == Some(Path::new("VOID_favorite.mp4"))));
        assert!(relocate(&mut list, &prefs, &inspect(&root.0, &favorite)?, false).is_err());
        assert!(favorite.is_file());
        Ok(())
    }

    #[test]
    fn manual_trash_keeps_subfolders_restores_after_restart_never_replaces() -> Result<()> {
        let root = Scratch::create()?;
        let original = sample(&root.0)?;
        let content = fs::read(&original)?;
        let mut list = scan(&root.0)?;
        let entry = inspect(&root.0, &original)?;
        let prefs = Preferences::default();
        relocate(&mut list, &prefs, &entry, false)?;
        assert!(!original.exists());
        assert!(crate::gallery(&root.0).0.is_empty());
        assert!(root.0.join(BIN).join(&entry.relative).is_file());
        let mut reloaded = scan(&root.0)?;
        assert_eq!(reloaded.trash, vec![entry.clone()]);
        fs::write(&original, b"KEEP")?;
        assert!(relocate(&mut reloaded, &prefs, &entry, true).is_err());
        assert_eq!(fs::read(&original)?, b"KEEP");
        fs::remove_file(&original)?;
        relocate(&mut reloaded, &prefs, &entry, true)?;
        assert_eq!(fs::read(&original)?, content);
        assert_eq!(reloaded.bytes, entry.bytes);
        assert_eq!(reloaded.trash, Vec::<Entry>::new());
        Ok(())
    }

    #[test]
    fn changed_and_traversing_entries_are_rejected() -> Result<()> {
        let root = Scratch::create()?;
        let original = sample(&root.0)?;
        let mut list = scan(&root.0)?;
        let mut entry = inspect(&root.0, &original)?;
        let prefs = Preferences::default();
        fs::write(&original, b"replacement")?;
        assert!(relocate(&mut list, &prefs, &entry, false).is_err());
        entry.relative = PathBuf::from("..").join("VOID_escape.mp4");
        entry.modified = SystemTime::UNIX_EPOCH;
        list.files.push(entry.clone());
        assert!(relocate(&mut list, &prefs, &entry, false).is_err());
        assert_eq!(fs::read(&original)?, b"replacement");
        Ok(())
    }
}
