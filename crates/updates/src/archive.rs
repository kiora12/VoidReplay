use super::{Kind, Release, Stage, open_readonly};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;

fn valid_segment(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    !stem.is_empty()
        && !name.ends_with([' ', '.'])
        && name.len() <= 180
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+@() -".contains(&b))
        && !matches!(stem.as_str(), "NUL" | "CON" | "PRN" | "AUX")
        && !["COM", "LPT"].into_iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn target(name: &[u8], root: &str) -> Result<PathBuf> {
    let name = std::str::from_utf8(name)?;
    let (folder, relative) = name.split_once('/').context("В архиве нет папки выпуска")?;
    ensure!(
        folder == root && relative.len() <= 420 && relative.split('/').all(valid_segment),
        "Недопустимый путь в архиве VOID"
    );
    Ok(PathBuf::from(relative))
}

/// Verify and unpack exclusively into a newly-created sibling directory.
/// Destination files are never opened with overwrite or link-follow semantics.
pub fn unpack(
    release: &Release,
    archive: &mut File,
    parent: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<Stage> {
    release.asset(Kind::Portable).verify(archive)?;
    let stage = Stage::new(parent)?;
    let mut zip = zip::ZipArchive::new(archive).context("Не удалось прочитать архив VOID")?;
    ensure!((1..=4096).contains(&zip.len()), "Неверное число файлов в архиве");
    let root = release.folder();
    let mut remaining = MAX_UNPACKED;
    for index in 0..zip.len() {
        ensure!(!cancelled(), "Обновление отменено");
        let mut file = zip.by_index(index).context("Файл в архиве повреждён")?;
        ensure!(
            file.is_file() && !file.is_symlink() && !file.encrypted(),
            "В архиве допускаются только обычные файлы"
        );
        let relative = target(file.name_raw(), &root)?;
        let out = stage.path().join(relative);
        let bytes = file.size();
        remaining =
            remaining.checked_sub(bytes).context("После распаковки архив превышает 1 ГБ")?;
        fs::create_dir_all(out.parent().context("Нет каталога для распаковки")?)?;
        let mut dst = File::create_new(&out).context("Файл в архиве повторяется или недоступен")?;
        let copied = io::copy(&mut file.by_ref().take(bytes + 1), &mut dst)?;
        ensure!(copied == bytes, "Размер распакованного файла не совпал");
    }
    for name in [
        "ffmpeg.exe",
        "ffprobe.exe",
        "VoidUpdate.exe",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "msvcp140.dll",
        "licenses/Cargo.lock",
    ] {
        ensure!(stage.path().join(name).is_file(), "В пакете отсутствует {name}");
    }
    release.executable().verify(&mut open_readonly(&stage.path().join("VoidReplay.exe"))?)?;
    Ok(stage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_dot_segments_links_windows_aliases_and_streams() -> Result<()> {
        let root = "VoidReplay-0.20.0-x64";
        for name in [
            "/a.exe", "../clip", "x/../a", "x//a", "./data", "x:N", "C:/a", "a\\b", "NUL.txt",
            "COM1", "AUX .txt", "lpt2.TXT", "CON", "test.", "test ", "e\0xe", "",
        ] {
            assert!(target(format!("{root}/{name}").as_bytes(), root).is_err(), "{name}");
        }
        assert!(target(b"VoidReplay-0.19.0-x64/VoidReplay.exe", root).is_err());
        let rel = "licenses/crates/ring-0.17.14/LICENSE";
        assert_eq!(target(format!("{root}/{rel}").as_bytes(), root)?, Path::new(rel));
        Ok(())
    }
}
