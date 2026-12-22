//! The recorder has already flushed its clips, released its windows and unlocked
//! its instance guard when this handoff runs. No capture is started from here.
use super::{MSI_RUNNER_FILES, Prepared, log, win};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use void_updates::{Stage, restart, stage_name, update_dir};

fn windows_installer(stage: Stage) -> Result<()> {
    let mut helper = Command::new(stage.path().join("VoidUpdate.exe"))
        .current_dir(stage.path())
        .arg("--apply-msi")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Не удалось запустить утилиту обновления VOID")?;
    let mut token = helper.stdin.take().context("Нет канала подтверждения MSI")?;
    token.write_all(b"VOID-MSI")?;
    drop(token);
    let _handoff = stage.keep();
    Ok(())
}

fn portable(stage: Stage, target: &Path) -> Result<()> {
    let exe = std::env::current_exe()?;
    let parent = exe.parent().and_then(Path::parent).context("Нет родительской папки")?;
    ensure!(
        target.parent() == Some(parent) && !target.try_exists()?,
        "Папка обновления уже занята"
    );
    win::move_file_no_replace(stage.path(), target)
        .context("Не удалось разместить обновление рядом с текущей версией")?;
    let _previous_path = stage.keep();
    // Leave the verified files available for manual startup if Windows refused the launch.
    restart(target)?;
    // Renamed portable installations do not match the ordinary sibling pattern.
    let standard = format!("VoidReplay-{}-x64", env!("CARGO_PKG_VERSION"));
    if !exe.parent().is_some_and(|p| p.ends_with(&standard))
        && let Err(err) = win::autostart::transfer_to(target.join("VoidReplay.exe"))
    {
        log(&format!("Не удалось обновить автозагрузку · {err}"));
    }
    Ok(())
}

impl Prepared {
    pub(in crate::ui::host) fn finish(self) -> Result<()> {
        let result = match self {
            Self::Installer(stage) => windows_installer(stage),
            Self::Portable { target, stage } => portable(stage, &target),
        };
        if let Err(err) = result {
            log(&format!("Ошибка обновления · {err:#}"));
            if let Ok(data) = update_dir() {
                let _ = fs::write(data.join("last-error.txt"), err.to_string());
            }
            let old = std::env::current_exe()?;
            restart(old.parent().context("Нет папки VOID")?)?;
        }
        Ok(())
    }
}

fn clear_runner(dir: &Path) {
    // Never recurse through the update cache. Remove only a finished copy of
    // the helper, after Windows no longer has its image mapped.
    let Ok(meta) = dir.symlink_metadata() else { return };
    if !meta.is_dir() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return;
        }
    }
    if dir.join(void_updates::MANIFEST).exists() {
        return;
    }
    for name in MSI_RUNNER_FILES {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
}

pub(in crate::ui::host) fn startup_message() -> String {
    if let Ok(data) = update_dir() {
        if let Ok(dirs) = data.read_dir() {
            for entry in dirs.flatten().take(64) {
                if entry.file_name().to_str().is_some_and(stage_name) {
                    clear_runner(&entry.path());
                }
            }
        }
        let path = data.join("last-error.txt");
        if path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= 4096)
            && let Ok(reason) = fs::read_to_string(&path)
        {
            let _ = fs::remove_file(path);
            return format!("Обновление не установлено · {reason}");
        }
    }
    concat!("VOID обновлён до ", env!("CARGO_PKG_VERSION")).to_owned()
}
