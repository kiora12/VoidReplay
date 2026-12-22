//! All network and package I/O stays on the single, short-lived update worker.
use super::{Candidate, MSI_RUNNER_FILES, Prepared, Progress, win};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use void_updates::{
    Kind, LATEST, MANIFEST, MAX_MANIFEST, Release, Stage, open_readonly, read_manifest, unpack,
    update_dir,
};

fn online(url: &str, manifest: bool) -> Result<impl Read> {
    win::releases::open(url).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound if manifest => anyhow::anyhow!(
            "Канал обновлений пока не опубликован или недоступен. Повторите проверку позже."
        ),
        io::ErrorKind::NotFound => {
            anyhow::anyhow!("В выпуске нет нужного файла. Повторите проверку позже.")
        }
        _ => anyhow::anyhow!(
            "Не удалось подключиться к GitHub. Проверьте сеть и повторите попытку. {err}"
        ),
    })
}

pub(super) fn check(path: Option<PathBuf>, progress: &Progress) -> Result<Candidate> {
    let data = if let Some(p) = path.as_ref() {
        ensure!(p.is_absolute(), "Нужен полный путь к описанию выпуска");
        read_manifest(p)?
    } else {
        let mut result = Vec::new();
        copy(online(LATEST, true)?, &mut result, MAX_MANIFEST, progress, Duration::from_secs(35))?;
        result
    };
    let release = Release::verify(&data)?;
    Ok(Candidate { release, data, local: path })
}

fn copy(
    mut input: impl Read,
    mut output: impl Write,
    max: u64,
    progress: &Progress,
    timeout: Duration,
) -> Result<u64> {
    let start = Instant::now();
    let mut block = vec![0; 128 * 1024];
    let mut total = 0_u64;
    loop {
        ensure!(!progress.cancelled(), "Загрузка отменена");
        ensure!(start.elapsed() < timeout, "Истекло время загрузки. Попробуйте ещё раз.");
        let n = input
            .read(&mut block)
            .context("Не удалось прочитать обновление. Повторите попытку.")?;
        if n == 0 {
            return Ok(total);
        }
        total = total.saturating_add(u64::try_from(n)?);
        ensure!(total <= max, "Получено больше данных, чем ожидалось. Загрузка прервана.");
        output
            .write_all(block.get(..n).context("Неверный размер блока")?)
            .context("Не удалось сохранить пакет. Проверьте свободное место.")?;
        progress.bytes.store(total, Ordering::Relaxed);
    }
}

pub(super) fn download(candidate: &Candidate, kind: Kind, progress: &Progress) -> Result<Stage> {
    let asset = candidate.release.asset(kind);
    let cache = update_dir()?;
    fs::create_dir_all(&cache).context("Не удалось открыть папку обновлений")?;
    ensure!(
        win::free_space(&cache).is_none_or(|b| b > asset.size() + 16 * 1024 * 1024),
        "Недостаточно места для загрузки обновления"
    );
    let stage = Stage::new(&cache)?;
    let filename = candidate.release.filename(kind);
    let path = stage.path().join(&filename);
    let mut dst = File::create_new(&path).context("Не удалось создать файл обновления")?;
    let limit = Duration::from_mins(20);
    let total = if let Some(local) = &candidate.local {
        let source = local.with_file_name(&filename);
        let file = open_readonly(&source)
            .with_context(|| format!("Положите {filename} рядом с {MANIFEST}"))?;
        copy(file, &mut dst, asset.size(), progress, limit)?
    } else {
        let url = candidate.release.url(kind);
        let stream = online(&url, false)?;
        copy(stream, &mut dst, asset.size(), progress, limit)?
    };
    ensure!(
        total == asset.size(),
        "Загрузка оборвалась. Получено {total} из {} байт.",
        asset.size()
    );
    dst.sync_all()?;
    drop(dst);
    progress.bytes.store(u64::MAX, Ordering::Relaxed);
    asset.verify(&mut open_readonly(&path)?)?;
    File::create_new(stage.path().join(MANIFEST))?.write_all(&candidate.data)?;
    Ok(stage)
}

fn stage_runner(current: &Path, pkg: &Stage) -> Result<()> {
    for name in MSI_RUNNER_FILES {
        let mut src = open_readonly(&current.join(name))
            .with_context(|| format!("Не найден {name}. Восстановите приложение через MSI."))?;
        let mut out = File::create_new(pkg.path().join(name))?;
        io::copy(&mut src, &mut out)?;
        out.sync_all()?;
    }
    Ok(())
}

pub(super) fn prepare(
    candidate: &Candidate,
    kind: Kind,
    pkg: Stage,
    progress: &Progress,
) -> Result<Prepared> {
    let release = &candidate.release;
    ensure!(release.is_newer()?, "Эта версия уже установлена");
    let exe = std::env::current_exe()?;
    let current = exe.parent().context("Неизвестная папка VOID")?;
    ensure!(
        exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("VoidReplay.exe")),
        "Обновлять можно только готовую сборку VOID"
    );
    let mut file = open_readonly(&pkg.path().join(release.filename(kind)))?;
    match kind {
        Kind::Installer => {
            release.asset(kind).verify(&mut file)?;
            stage_runner(current, &pkg)?;
            Ok(Prepared::Installer(pkg))
        }
        Kind::Portable => {
            let parent = current.parent().context("Распакуйте VOID в отдельную папку")?;
            let target = parent.join(release.folder());
            if target.try_exists()? {
                bail!(
                    "Папка {} уже существует. Переместите её перед обновлением.",
                    release.folder()
                );
            }
            let stage = unpack(release, &mut file, parent, || progress.cancelled())
                .context("Не удалось подготовить портативную версию")?;
            Ok(Prepared::Portable { target, stage })
        }
    }
}

pub(super) fn kind(current: &Path) -> Kind {
    // Path equality on Windows understands both separators. Comparing raw
    // OsStrs misclassified "Programs/VoidReplay" as a portable installation.
    let folded = |p: &Path| PathBuf::from(p.as_os_str().to_ascii_lowercase());
    if void_updates::installed_dir().is_ok_and(|p| folded(&p) == folded(current)) {
        Kind::Installer
    } else {
        Kind::Portable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn selects_msi_for_the_windows_install_path_only() -> Result<()> {
        let installed = void_updates::installed_dir()?;
        let parent = installed.parent().context("Нет папки Programs")?;
        let profile = parent.parent().context("Нет локального профиля")?;
        assert_eq!(kind(&profile.join(r"Programs\VoidReplay")), Kind::Installer);
        assert_eq!(kind(&profile.join("PROGRAMS/voidreplay")), Kind::Installer);
        assert_eq!(kind(&profile.join("Programs/VoidReplay-old")), Kind::Portable);
        assert_eq!(kind(&installed.join("subfolder")), Kind::Portable);
        Ok(())
    }

    #[test]
    fn installer_runner_keeps_its_local_runtime_and_never_overwrites() -> Result<()> {
        let source = Stage::new(&std::env::temp_dir())?;
        fs::write(source.path().join("VoidUpdate.exe"), b"helper")?;
        let incomplete = Stage::new(&std::env::temp_dir())?;
        assert!(stage_runner(source.path(), &incomplete).is_err());
        fs::write(source.path().join("vcruntime140.dll"), b"runtime")?;
        let pkg = Stage::new(&std::env::temp_dir())?;
        stage_runner(source.path(), &pkg)?;
        assert_eq!(fs::read(pkg.path().join("VoidUpdate.exe"))?, b"helper");
        assert_eq!(fs::read(pkg.path().join("vcruntime140.dll"))?, b"runtime");
        assert!(stage_runner(source.path(), &pkg).is_err());
        Ok(())
    }

    #[test]
    fn cancellation_and_size_are_checked_before_writing() -> Result<()> {
        let mut output = Vec::new();
        let deadline = Duration::from_secs(2);
        let p = Progress::default();
        assert!(copy(b"oversize".as_slice(), &mut output, 4, &p, deadline).is_err());
        assert_eq!(output.as_slice(), b"");
        assert_eq!(copy(b"good".as_slice(), &mut output, 4, &p, deadline)?, 4);
        p.cancel.store(true, Ordering::Relaxed);
        assert!(copy(b"more".as_slice(), &mut output, 4, &p, deadline).is_err());
        assert_eq!(output, b"good");
        Ok(())
    }
}
